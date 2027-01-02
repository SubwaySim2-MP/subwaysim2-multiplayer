--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Coupling.lua
--
-- Coupling a unit to the train the player drives, and leaving one, where its timetable plans
-- that: in the sidings of the U8 (map mod UBahnSimBerlin_Gesamt, USB_TrainCoupling.lua).
-- Everywhere else trains can't be coupled or split (Patches/Coupling).
--
-- The server says ahead of time what is planned (TRAIN_COUPLING: at which stop of which trip;
-- for a coupling also the unit and its numbers). Here, for the player who drives the train:
--   * the unit that waits is put into the siding once the train's route leads there, and the train
--     couples to it on contact as in singleplayer; too fast, and it is put back (isTooFast)
--   * the map mod's button in the cab splits the train: the unit of that cab stays, the player goes
--     to the cab at the other end
--   * if the game's local AI drives, the map mod's AI does either
-- Then the game tells the server (PLAYER_COUPLING), which makes the train longer or shorter for
-- everybody: it sends the train's new cars (TRAIN_SPAWN again), and the others make their puppet
-- anew. If the player doesn't do it, the server does after a while, and the same is done here.
-- If the server doesn't accept it, it gets the train back.
--
-- The server has no train for a unit that waits or stays: only the player who couples or splits
-- sees it, and it is gone a little later.
--
--
-- Author:	divadsn
-- Date:	02/01/2027
--
--

MP_Coupling = MP_Coupling or {};

MP_Coupling.COUPLE	= 1;
MP_Coupling.SPLIT	= 2;

local RETRY_UNIT		= 2.0;		-- s until the unit is tried again when something stands in its place
local BACK_OFF			= 0.5;		-- m back after driving into the unit too fast, before it can be coupled
local MOVES				= 0.5;		-- m/s: the train moves, and which end leads is where it arrives
local FINISH_MAX		= 20.0;		-- s what the server did may take here (the electrical coupling lets go first)
local LEFT_INTERVAL		= 1.0;		-- s between looks at the units left behind
local LEFT_MAX			= 180.0;	-- s one stays at most
local LEFT_BEHIND		= 150.0;	-- m from the train: nobody looks any more
local LEFT_ROOM			= 120.0;	-- m to another train that comes: the server has nothing standing there

MP_Coupling.planned	= nil;		-- { trainId, change, trip, stopIndex, composition, cars }
MP_Coupling.unit	= nil;		-- the unit that waits: { composition, length, platform }
MP_Coupling.left	= {};		-- units that stay: composition -> since
MP_Coupling.stats	= MP_Coupling.stats or { coupled = 0, split = 0, byServer = 0, refused = 0 };

local function now()
	return MP_Net.now();
end;

local function log(text, ...)
	MP_Net.log("[Coupling] " .. text, ...);
end;

local function tripOf(timetable)
	if timetable == nil then
		return nil;
	end;
	local ok, id = pcall(timetable.getLatestUniqueId, timetable);
	return ok and id or nil;
end;

--- The train this player drives and what is planned for it, or nil.
local function current()
	local driving, planned = MP_Takeover.driving, MP_Coupling.planned;
	if driving == nil or planned == nil or planned.trainId ~= driving.trainId then
		return nil;
	end;
	return driving, planned;
end;

---------------------------------------------------------------------------------------
-- what is planned

--- TRAIN_COUPLING from the server.
function MP_Coupling:onPlanned(data)
	local driving = MP_Takeover.driving;
	local told = driving ~= nil and driving.trainId == data.trainId and driving.reformed or nil;
	self.planned = nil;
	if self.finishing == nil then
		self:removeUnit();
	end;
	if data.change == 0 then
		if told ~= nil then
			self:onRefused(driving);
		end;
		return;
	end;
	self.planned = {
		trainId		= data.trainId,
		change		= data.change,
		trip		= MP_Puppets.timetableId(data.tripKey, data.tripDay),
		stopIndex	= data.stopIndex,
		composition	= data.composition,
		cars		= data.cars,
	};
	log("Train %d is to %s at stop %d of %s", data.trainId, data.change == self.COUPLE and "couple " .. data.composition or "leave a unit",
		data.stopIndex, tostring(self.planned.trip));
end;

--- Nothing is planned any more.
function MP_Coupling:clear()
	self.planned, self.finishing = nil, nil;
	self:removeUnit();
end;

--- The server didn't take what was done here: its train has other cars than ours.
function MP_Coupling:onRefused(driving)
	self.stats.refused = self.stats.refused + 1;
	driving.reformed = nil;
	log("Train %d: the server did not accept it", driving.trainId);
	local puppet = MP_Puppets.puppets[driving.trainId];
	if puppet ~= nil then
		puppet.formation = -1;		-- made anew with the server's cars
	end;
	local freePlay = driving.freePlay;
	local name = MP_Takeover.nameOf(driving.composition.timetable, driving.service);
	if MP_Takeover:handBack("coupled or split where the server doesn't have it") and freePlay ~= nil then
		freePlay:showMessage(MP_Texts.get("$MP_Coupling_Refused", name));
	end;
end;

--- Is this the stop where the train the player drives couples or splits? For the map mod's tasks
--- and AI, which would do it wherever the timetable says so (Patches/UBahnSimBerlin_Gesamt).
---@param change integer|nil only this one
function MP_Coupling:plansAt(timetable, stopIndex, change)
	local _, planned = current();
	if self.finishing ~= nil then
		planned = self.finishing.planned;		-- until it is done here as well
	end;
	return planned ~= nil and (change == nil or planned.change == change) and stopIndex == planned.stopIndex
		and tripOf(timetable) == planned.trip;
end;

--- The same for the game's AI, which knows the stop itself.
function MP_Coupling:plansFor(composition, timetable, stopIndex)
	return MP_Takeover.isDrivingComposition(composition) and self:plansAt(timetable, stopIndex);
end;

--- Is something planned for the train of this player (the radio call of the map mod)?
function MP_Coupling:isPlanned()
	return current() ~= nil;
end;

--- The stop our train is at or heads for.
local function stopOf(driving)
	if driving.mode == "ai" then
		local ai = driving.ai;
		return ai ~= nil and ai.timetable or nil, ai ~= nil and ai.currentStopIndex or nil;
	end;
	return MP_Takeover:updatePlayerStop();
end;

---------------------------------------------------------------------------------------
-- the unit that waits

local function destroy(composition)
	if not composition.killPending then
		composition.timetable = nil;
		pcall(composition.destroy, composition, true);
	end;
end;

function MP_Coupling:removeUnit()
	local unit = self.unit;
	self.unit = nil;
	if unit ~= nil then
		destroy(unit.composition);
	end;
end;

--- How many multiple units a train has.
local function countUnits(composition)
	local units, count = {}, 0;
	for _, vehicle in ipairs(composition:getVehicles()) do
		local unit = vehicle.getMultipleUnit ~= nil and vehicle:getMultipleUnit() or vehicle;
		if not units[unit] then
			units[unit] = true;
			count = count + 1;
		end;
	end;
	return count;
end;

--- Does the train's way lead into the siding now? The server lets it in on sight, as something
--- stands there; or it is already on its way.
local function leadsThere(driving, planned)
	for _, route in pairs(MP_World.routes) do
		if route.trainId == driving.trainId and route.allowOccupied then
			return true;
		end;
	end;
	local timetable, stopIndex = stopOf(driving);
	return stopIndex == planned.stopIndex and tripOf(timetable) == planned.trip;
end;

--- Puts the unit there: its near end where the train stops, so that the longer train stands where
--- one of that length stops. As for every server train, its front looks in platform direction 1.
local function createUnit(driving, planned)
	local timetable = MP_Puppets:findTimetableById(planned.trip);
	local stop = timetable ~= nil and timetable:getStop(planned.stopIndex) or nil;
	if stop == nil then
		error("the stop is not known here");
	end;
	local units = countUnits(driving.composition);
	local length = driving.composition:getLength() / units;
	local segment, distance = stop.station:getPlatformAimSegment(stop.platform, stop.direction, length * (units + 1));
	local place = { segment = segment, distance = distance, rearLeads = stop.direction == 2, length = length,
		id = tostring(driving.trainId) .. " unit", cars = planned.cars };
	local ok, composition = MP_Identity.create(place, MP_Puppets.create, g_controlCenter, place, planned.composition);
	if not ok then
		error(composition, 0);
	end;
	if composition == nil then
		return nil;		-- something else stands there
	end;
	MP_Coupling.coupler().parkStandingPart(composition);
	return { composition = composition, length = composition:getLength(), platform = tostring(stop.platform), stop = stop };
end;

function MP_Coupling:updateUnit(driving, planned)
	local unit = self.unit;
	if unit ~= nil then
		if unit.hitAt ~= nil and (driving.composition:getBogieLocation(true) - unit.hitAt):magnitude() > BACK_OFF then
			unit.hitAt = nil;
		end;
		if tostring(unit.stop.platform) == unit.platform and not unit.composition.killPending then
			return;
		end;
		self:removeUnit();		-- the server sends the train into another siding
	end;
	if now() < (planned.retryAt or 0) or not leadsThere(driving, planned) then
		return;
	end;
	planned.retryAt = now() + RETRY_UNIT;
	local ok, result = pcall(createUnit, driving, planned);
	if not ok then
		if not planned.warned then
			planned.warned = true;
			log("Cannot put the unit %s there: %s", tostring(planned.composition), tostring(result));
		end;
	elseif result ~= nil then
		self.unit = result;
		log("The unit %s waits for train %d", planned.composition, driving.trainId);
	end;
end;

--- Our train touches its unit: does it come too fast to couple? In singleplayer that ends the
--- scenario. Here the train stops and is put back a few metres (MP_Takeover:putBackFromUnit), and
--- the player tries again. Until it is away from the unit it can't couple: it still touches it.
---@param isFront boolean the train's end that touches it
---@param speed number m/s
function MP_Coupling:isTooFast(composition, isFront, speed)
	local unit = self.unit;
	if speed > RailVehicle.MAX_COUPLE_SPEED / 3.6 then
		unit.hitAt = composition:getBogieLocation(true);
		log("The train drove into the unit with %.0f km/h: not coupled", speed * 3.6);
		MP_Takeover:putBackFromUnit(composition, isFront and 1 or -1);
	end;
	if unit.hitAt == nil then
		return false;
	end;
	composition:setCurrentSpeed(0);
	if MP_Takeover.putBack == nil then
		MP_GameMode.refuseCoupling("$MP_Coupling_BackOff");		-- there was no room to put it back
	end;
	return true;
end;

--- May these two couple when they touch? Only our train and its unit.
function MP_Coupling:allowsContact(vehicle, hitVehicle)
	local driving, planned = current();
	return driving ~= nil and self.unit ~= nil and planned.change == self.COUPLE
		and vehicle:getTrainComposition() == driving.composition and hitVehicle:getTrainComposition() == self.unit.composition;
end;

---------------------------------------------------------------------------------------
-- done here

--- The train has other cars now: tells the server, unless the server did it first.
function MP_Coupling:onReformed(driving, change, length)
	local train = MP_World.trains[driving.trainId];
	driving.cars = driving.composition:getVehicleCount();
	driving.vehicleSent, driving.doorsKey, driving.stood = nil, nil, nil;		-- told anew, car by car
	if change == self.COUPLE then
		self.stats.coupled = self.stats.coupled + 1;
	else
		self.stats.split = self.stats.split + 1;
	end;
	log("Train %d has %s a unit: %.0f m", driving.trainId, change == self.COUPLE and "coupled" or "left", driving.composition:getLength());
	local finishing = self.finishing;
	if finishing == nil or self.planned == finishing.planned then
		self.planned = nil;		-- (or the server has told the next one already)
	end;
	self.finishing = nil;
	if finishing ~= nil then
		local puppet = MP_Puppets.puppets[driving.trainId];
		if puppet ~= nil and train ~= nil then
			puppet.formation = train.formation;
		end;
		return;
	end;
	driving.reformed = { change = change, length = length, direction = driving.arrival };
	MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.PLAYER_COUPLING, { trainId = driving.trainId, change = change });
end;

--- The train was split into the part that stays and the one that goes on with its timetable
--- (USB_TrainCoupling.handOverTrain): what we have of our train goes with the latter.
function MP_Coupling:onSplit(standing, continuing)
	local driving = MP_Takeover.driving;
	if driving == nil or driving.composition ~= standing and driving.composition ~= continuing then
		return;
	end;
	local freePlay, train = driving.freePlay, MP_World.trains[driving.trainId];
	standing.mpTrainId = nil;
	self.left[standing] = now();
	if driving.composition == standing then
		MP_Takeover.unguard(standing);
		standing.onPassedStopSignal, standing.resetCourseNumber = nil, nil;		-- the class's
		driving.composition, driving.keptDoors = continuing, nil;
		continuing.mpTrainId = driving.trainId;
		MP_Takeover.keepFromControlCenter(continuing);
		MP_Takeover:watchRedSignals(continuing);
		MP_Takeover.watchBodies(driving);
		if driving.mode == "ai" then
			driving.ai = continuing.aiController;
			MP_Takeover:guard(driving.ai, continuing.timetable or driving.ai.timetable);
		end;
		local puppet = MP_Puppets.puppets[driving.trainId];
		if puppet ~= nil then
			puppet.composition = continuing;
		end;
	end;
	if train ~= nil then
		MP_Identity.apply(train, continuing);
	end;
	if freePlay ~= nil then
		if freePlay.serviceComposition == standing then
			freePlay.serviceComposition = continuing;
		end;
		self.moveTasks(freePlay.scenario, standing, continuing);
	end;
	self:onReformed(driving, self.SPLIT, standing:getLength());
end;

--- The player's tasks are about a car of the train; it must not be one that stays.
function MP_Coupling.moveTasks(scenario, standing, continuing)
	local function stays(vehicle)
		return vehicle ~= nil and vehicle:getTrainComposition() == standing;
	end;
	local first, last = continuing:getFirstVehicle(false), continuing:getLastVehicle(false);
	local vehicle = MP_Takeover.driving.arrival == 1 and first or last;		-- the one farthest from the part that stays
	if stays(scenario.lastPlayerVehicle) then
		scenario.lastPlayerVehicle = vehicle;
	end;
	local tasks, task = scenario.tasks, scenario.currentTask;
	if tasks ~= nil and stays(tasks.mainVehicle) then
		tasks.mainVehicle = vehicle;
	end;
	if task ~= nil and task.overrideParameter ~= nil and stays(task.mainVehicle) then
		task:overrideParameter("mainVehicle", vehicle);
	end;
end;

--- Our train has taken in the unit that waited.
function MP_Coupling:watchContact(driving)
	local count = driving.composition:getVehicleCount();
	driving.cars = driving.cars or count;
	local unit = self.unit;
	if unit == nil or count <= driving.cars then
		return;
	end;
	self.unit = nil;
	local train = MP_World.trains[driving.trainId];
	if train ~= nil then
		MP_Identity.apply(train, driving.composition);		-- the cab at the new end
	end;
	self:onReformed(driving, self.COUPLE, unit.length);
end;

--- The server hasn't made the train longer or shorter yet: for it the end that arrived is where it was.
---@return number segment
---@return number distance
function MP_Coupling:reportedEnd(driving, direction, segment, distance)
	local reformed = driving.reformed;
	if reformed == nil or direction ~= reformed.direction then
		return segment, distance;
	end;
	local toSegment, toDistance = RailwaySystem.walkOnSegment(segment, distance,
		reformed.change == self.COUPLE and -reformed.length or reformed.length);
	if toSegment == nil then
		return segment, distance;
	end;
	return toSegment, toDistance;
end;

---------------------------------------------------------------------------------------
-- splitting

--- The car at the end the train came in with.
local function arrivalVehicle(driving)
	local composition = driving.composition;
	return driving.arrival == -1 and composition:getLastVehicle(false) or composition:getFirstVehicle(false);
end;

--- May the player leave the unit of this cab here?
---@return boolean may
---@return string|nil message why not, if it is not simply forbidden
function MP_Coupling:maySplit(cab)
	local driving, planned = current();
	if driving == nil or planned.change ~= self.SPLIT or cab:getVehicle():getTrainComposition() ~= driving.composition
		or not MP_Takeover.isStanding(driving.composition) then
		return false;
	end;
	local timetable, stopIndex = stopOf(driving);
	if not self:plansAt(timetable, stopIndex) or not self:standsThere(driving, timetable, stopIndex) then
		return false;
	end;
	if cab:getVehicle() ~= arrivalVehicle(driving) then
		return false, "$MP_Coupling_OtherCab";
	end;
	return true;
end;

function MP_Coupling:standsThere(driving, timetable, stopIndex)
	local stop = timetable:getStop(stopIndex);
	local station = stop ~= nil and (stop.station.detectorStation or stop.station) or nil;
	return station ~= nil and station:isTouchingPlatform(driving.composition, stop.platform) == true;
end;

---------------------------------------------------------------------------------------
-- done by the server

--- The train has other cars on the server (MP_World:changeFormation).
function MP_Coupling:onFormation(train)
	local driving = MP_Takeover.driving;
	if driving == nil or driving.trainId ~= train.id then
		return;
	end;
	driving.vehicleSent, driving.doorsKey = nil, nil;		-- the server has forgotten them
	if driving.reformed ~= nil then
		driving.reformed = nil;		-- what was done here
		local puppet = MP_Puppets.puppets[train.id];
		if puppet ~= nil then
			puppet.formation = train.formation;
		end;
		return;
	end;
	local more = (train.length or 0) - driving.composition:getLength();
	if math.abs(more) < 2 then
		return;
	end;
	self.stats.byServer = self.stats.byServer + 1;
	self.finishing = { change = more > 0 and self.COUPLE or self.SPLIT, since = now(), planned = self.planned };
	log("Train %d: the server has %s a unit", train.id, more > 0 and "coupled" or "left");
end;

--- The end of `other` that is nearer to a place, as TrainComposition.coupleCompositions wants it.
local function nearEnd(other, location)
	local function metres(isFront)
		return (other:getBogieLocation(isFront) - location):magnitude();
	end;
	local isFront = metres(true) < metres(false);
	return isFront and other:getFirstVehicle(false) or other:getLastVehicle(false), isFront;
end;

--- Does here what the server has done. Once: the electrical coupling may take a while to let go.
function MP_Coupling:finish(driving)
	local finishing = self.finishing;
	if finishing.started then
		if now() - finishing.since > FINISH_MAX then
			error("it takes too long");
		end;
		return;
	end;
	finishing.started = true;
	local composition = driving.composition;
	if finishing.change == self.COUPLE then
		if self.unit == nil and finishing.planned ~= nil then
			self.unit = createUnit(driving, finishing.planned);
		end;
		if self.unit == nil then
			error("the unit is not there");
		end;
		local other = self.unit.composition;
		local isFront = driving.arrival ~= -1;
		local vehicle, otherFront = nearEnd(other, composition:getBogieLocation(isFront));
		self.coupler().releaseStandingUnit(other);
		composition:setCurrentSpeed(0);
		composition:coupleCompositions(arrivalVehicle(driving), isFront, vehicle, otherFront);
		self:watchContact(driving);
	else
		local cab = arrivalVehicle(driving):getCabForDirection(driving.arrival or 1);
		if cab == nil then
			error("no cab at that end");
		end;
		self.uncoupling = true;
		local ok, done = pcall(self.coupler().requestUncoupleFromCab, cab);
		self.uncoupling = nil;
		if not ok or not done then
			error(ok and "it can't be split" or done, 0);
		end;
	end;
	if driving.freePlay ~= nil then
		driving.freePlay:showMessage(finishing.change == self.COUPLE and "$MP_Coupling_ServerCoupled" or "$MP_Coupling_ServerSplit");
	end;
end;

---------------------------------------------------------------------------------------

--- The map mod's functions for it (USB_TrainCoupling), or nil.
function MP_Coupling.coupler()
	return MP_GesamtPatch.findClass("USB_TrainCoupling", "handOverTrain");
end;

--- Every frame for the train the player drives, before it is reported (MP_Takeover).
function MP_Coupling:updateDriving(driving)
	self:watchContact(driving);
	local speed = driving.composition:getCurrentSpeed() or 0;
	if math.abs(speed) > MOVES and driving.reformed == nil and self.finishing == nil then
		driving.arrival = speed < 0 and -1 or 1;
	end;
	if driving.arrival == nil then
		driving.arrival = driving.composition:getActiveDirection() == -1 and -1 or 1;
	end;
	if self.finishing ~= nil then
		local ok, err = pcall(self.finish, self, driving);
		if not ok then
			self.finishing = nil;
			self:clear();
			log("Train %d: cannot do here what the server did: %s", driving.trainId, tostring(err));
		end;
		return;
	end;
	local ours, planned = current();
	if ours ~= nil and planned.change == self.COUPLE and self.coupler() ~= nil then
		self:updateUnit(driving, planned);
	end;
end;

--- Is another train coming, or ours far enough away?
local function isInTheWay(composition, since)
	if now() - since > LEFT_MAX then
		return true;
	end;
	local location = composition:getBogieLocation(true);
	local driving = MP_Takeover.driving;
	for id, puppet in pairs(MP_Puppets.puppets) do
		local other = puppet.composition;
		if not other.killPending and other ~= composition then
			local metres = math.min((other:getBogieLocation(true) - location):magnitude(), (other:getBogieLocation(false) - location):magnitude());
			if driving ~= nil and driving.trainId == id then
				if metres > LEFT_BEHIND then
					return true;
				end;
			elseif metres < LEFT_ROOM and math.abs(other:getCurrentSpeed() or 0) > MOVES then
				return true;
			end;
		end;
	end;
	return false;
end;

function MP_Coupling:updateLeft(dt)
	self.leftTimer = (self.leftTimer or 0) - dt;
	if self.leftTimer > 0 then
		return;
	end;
	self.leftTimer = LEFT_INTERVAL;
	for composition, since in pairs(self.left) do
		if composition.killPending then
			self.left[composition] = nil;
		elseif not composition:getIsPlayerInCab() and not composition:isPlayerInside() and isInTheWay(composition, since) then
			self.left[composition] = nil;
			destroy(composition);
		end;
	end;
end;

function MP_Coupling:updateNoPause(dt)
	if MP_Session.state ~= "connected" or not MP_Puppets.isActive() then
		-- the trains go with the map; only what the session put there has to
		if self.planned ~= nil or self.unit ~= nil or next(self.left) ~= nil then
			self:clear();
			for composition in pairs(self.left) do
				destroy(composition);
			end;
			self.left = {};
		end;
		return;
	end;
	if MP_Takeover.driving == nil and MP_Takeover.pending == nil and (self.planned ~= nil or self.unit ~= nil) then
		self:clear();
	end;
	local ok, err = pcall(self.updateLeft, self, dt);
	if not ok and not self.warned then
		self.warned = true;
		log("Error: %s", tostring(err));
	end;
end;

function MP_Coupling.getStatusText()
	local s = MP_Coupling.stats;
	return string.format("coupled %d, split %d, by the server %d, refused %d", s.coupled, s.split, s.byServer, s.refused);
end;

MP_Gate.addListener(MP_Coupling);
