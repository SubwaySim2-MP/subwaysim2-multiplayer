--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Use.lua
--
-- What a player does with a train they don't drive: opening and closing passenger doors,
-- windows and the doors between cars, folding seats. Everybody sees it, the driver included.
-- Cabs are their driver's alone.
--
-- A click works on the player's own puppet as in the game. What it changed goes to the server
-- as a request (PLAYER_USE): "door 3 on the left of car 2: open", never "toggle". The server
-- checks that the player is at the train, that the driver has that side unlocked (the AI's
-- train: that it stands with open doors) and that it isn't too much, and passes it on
-- (TRAIN_USE):
--   * another player drives: to them alone. Their game checks again and does it, and everybody
--     sees it as anything else on their train (MP_Doors; MP_Vehicle: d<n> and a<n>)
--   * nobody drives: to everyone. Windows and seats are kept (train.used), also for cars that
--     get their body later and for players who join later; a door is opened or closed once
-- Until the answer can be seen, the player's own click isn't undone by what the driver's train
-- still shows (mpAsked). Without an answer it is, after ASK_TIME: it was refused.
--
-- What can be asked for (the server knows only these kinds):
--   1  a passenger door, never a locked one: locking a side closes its doors, so nobody can keep
--      a train from leaving
--   2  a door of DoorManager.cabDoors that isn't a cab's: windows, doors at the car's end
--   3  a folding seat that isn't a cab's: a thing of InteractableComponent.interactablesWithAnim in
--      a car with passenger doors (a work wagon's are its gates)
--   4  a cab's door, only while nobody drives. Closed by itself when the train departs
-- A cab's is what can keep the train from moving, what the cab names as its doors, and
-- everything within CAB_REACH of a driver's place (isCab). So this works for the vehicles of
-- any mod, without a list of them. In a train another player drives a cab's things don't even
-- react to the click (the game itself lets some of them move: cab doors, sun visors, touch
-- screens). The driver's seat does: it says who drives. In a train nobody drives neither, except
-- for the cab's doors: through them one gets in to take over. Everybody sees them move, else
-- the new driver would walk through a closed door.
--
-- Not sent: ladders, plugs, the gates, lamps and switches of work wagons.
--
--
-- Author:	divadsn
-- Date:	28/12/2026
--
--

MP_Use = MP_Use or {};

MP_Use.WATCH_TIME		= 1.5;		-- s after the click is over: doors may start late (A3E: one of a pair after the other)
MP_Use.BUTTON_TIME		= 0.3;		-- s the same for a button that opens some door of the car
MP_Use.ASK_TIME			= 4.0;		-- s the player's own click stands without an answer
MP_Use.DO_TIME			= 4.0;		-- s a request is tried: the thing may still be moving
MP_Use.STEP_INTERVAL	= 0.2;		-- s between tries
MP_Use.CAB_REACH		= 2.5;		-- m along the car from a driver's place: the cab

MP_Use.SCREEN_REACH		= 7.5;		-- m from the camera to a driver's place whose screens may be in view (the game's reach is 5)

MP_Use.DOOR		= 1;
MP_Use.WINDOW	= 2;
MP_Use.CAB_DOOR	= 4;
MP_Use.SEAT		= 3;

MP_Use.watches	= {};		-- clicks whose effect is looked for
MP_Use.orders	= {};		-- what the driver's train here was asked for
MP_Use.moving	= {};		-- folding seats the game doesn't move by itself
MP_Use.stats	= MP_Use.stats or { asked = 0, received = 0, done = 0, refused = 0, undone = 0, blocked = 0 };

local LEFT, RIGHT = -1, 1;			-- RVDM_DoorSide

local function now()
	return MP_Net.now();
end;

local function log(text, ...)
	MP_Net.log("[Use] " .. text, ...);
end;

local function myPlayerId()
	return MP_Session.server ~= nil and MP_Session.server.playerId or nil;
end;

local function hasBody(vehicle)
	return not vehicle.isVirtual and vehicle.vehicleBody ~= nil;
end;

local function drivenByOther(train)
	return train.driverId ~= nil and train.driverId ~= myPlayerId();
end;

---------------------------------------------------------------------------------------
-- the things

--- The folding seats of a car: its things that move by an animation, by name: { thing, component }.
--- Their number in this list is the same on every client. None in a car nobody rides in.
function MP_Use.seats(vehicle)
	local doorManager = MP_Vehicle.component(vehicle, DoorManager);
	if doorManager == nil or #(doorManager.passengerDoors or {}) == 0 then
		return {};
	end;
	local component = MP_Vehicle.component(vehicle, InteractableComponent);
	local things = component ~= nil and component.interactablesWithAnim or nil;
	if things == nil or next(things) == nil then
		return {};
	end;
	local cached = component.mpSeats;
	if cached == nil or cached.things ~= things or cached.body ~= vehicle.vehicleBody then
		local names, list = {}, {};
		for name in pairs(things) do
			table.insert(names, name);
		end;
		table.sort(names);
		for i, name in ipairs(names) do
			local steps = 0;
			for _ in pairs(things[name].animSequences or {}) do
				steps = steps + 1;
			end;
			list[i] = { thing = things[name], component = component, steps = math.max(steps, 1) };
		end;
		cached = { things = things, body = vehicle.vehicleBody, list = list };
		component.mpSeats = cached;
	end;
	return cached.list;
end;

--- 0: as it was built, then its steps. After the last one it is as it was built.
function MP_Use.seatState(seat)
	return (seat.thing.animInteractable.clickCount or 0) % seat.steps;
end;

--- Moves a seat step by step, without its 2D sound; a step waits for the one before.
function MP_Use.stepSeat(seat, target)
	MP_Vehicle.silently(function()
		for _ = 1, seat.steps do
			local interactable = seat.thing.animInteractable;
			local before = interactable.clickCount;
			if MP_Use.seatState(seat) == target then
				return;
			end;
			interactable.callback(true);
			if interactable.clickCount == before then
				return;		-- still moving: again next time
			end;
			MP_Use.moving[seat.thing] = seat;
		end;
	end);
end;

--- The game moves these only where the player may use the train (InteractableComponent.update).
local function moveSeats(dt)
	for thing, seat in pairs(MP_Use.moving) do
		local vehicle = seat.component.vehicle;
		local sequence = thing.animSequences[thing.currentAnimSequence];
		if sequence == nil or sequence.isOver or not hasBody(vehicle) or seat.component.interactablesWithAnim ~= seat.component.mpSeats.things then
			MP_Use.moving[thing] = nil;
		elseif not vehicle:getTrainComposition():allowUserInteractions() then
			sequence.animationCurrentTime = sequence.animationCurrentTime + sequence.rateScale * dt;
			AnimInstance.setAnimationTime(thing.animInteractable.animInstance, thing.animNameABP, sequence.animationCurrentTime);
			sequence.isOver = sequence.animationDuration < sequence.animationCurrentTime;
		end;
	end;
end;

local function placeOf(object, method)
	local ok, loc = pcall(function() return object[method](object); end);
	return ok and loc or nil;
end;

local function driversPlace(cab)
	return cab.iaCabSeat ~= nil and placeOf(cab.iaCabSeat, "getLocation") or placeOf(cab, "getInteriorCamLocation");
end;

--- How far along the car `loc` is from the nearest driver's place; nil when that isn't known,
--- math.huge in a car without a cab.
local function cabDistance(vehicle, loc)
	local nearest = math.huge;
	for _, cab in ipairs(vehicle.cabs or {}) do
		local place = driversPlace(cab);
		if place == nil or loc == nil then
			return nil;
		end;
		local forward = Actor.getForwardVector(vehicle.vehicleBody);
		nearest = math.min(nearest, math.abs((loc.x - place.x) * forward.x + (loc.y - place.y) * forward.y + (loc.z - place.z) * forward.z));
	end;
	return nearest;
end;

--- Whether the player may touch the screen in view (the game doesn't say which one it is): the
--- nearest driver's place within reach is in the train they drive, or there is none.
function MP_Use.mayTouch()
	local eye = g_cameraLocation;
	local nearest, isMine = MP_Use.SCREEN_REACH, true;
	for trainId, puppet in pairs(eye ~= nil and MP_Puppets.puppets or {}) do
		local train = MP_World.trains[trainId];
		local isTheirs = not puppet.driven and (train == nil or train.driverId == nil or train.driverId ~= myPlayerId());
		for _, vehicle in ipairs(not puppet.composition.killPending and puppet.composition:getVehicles() or {}) do
			for _, cab in ipairs(hasBody(vehicle) and vehicle.cabs or {}) do
				local place = driversPlace(cab);
				local distance = place ~= nil and math.sqrt((place.x - eye.x) ^ 2 + (place.y - eye.y) ^ 2 + (place.z - eye.z) ^ 2) or math.huge;
				if distance < nearest then
					nearest, isMine = distance, not isTheirs;
				end;
			end;
		end;
	end;
	return isMine;
end;

--- Whether a cab calls this door of DoorManager.cabDoors its own.
local function isNamedByCab(vehicle, index)
	for _, cab in ipairs(vehicle.cabs or {}) do
		local companion = cab.cabData ~= nil and cab.cabData.companion or nil;
		if type(companion) == "table" then
			if companion.partitionCabDoor == index then
				return true;
			end;
			for _, entry in pairs(type(companion.entries) == "table" and companion.entries or {}) do
				if type(entry) == "table" and entry.cabDoor == index then
					return true;
				end;
			end;
		end;
	end;
	return false;
end;

--- Whether a window, end door or seat belongs to a cab: only its driver may use it.
function MP_Use.isCab(vehicle, kind, index, item)
	if kind == MP_Use.DOOR then
		return false;
	end;
	local interactable = item.interactable;
	if kind == MP_Use.SEAT then
		interactable = item.thing.animInteractable;
	elseif item.canPreventTraction ~= nil and item:canPreventTraction() or isNamedByCab(vehicle, index) then
		return true;
	end;
	if item.mpIsCab == nil then
		local distance = cabDistance(vehicle, interactable ~= nil and placeOf(interactable, "getLocation") or nil);
		if distance == nil then
			return true;		-- not known: better not
		end;
		item.mpIsCab = distance <= MP_Use.CAB_REACH;
	end;
	return item.mpIsCab;
end;

--- Whether a thing of a cab is a door, not a window: by what the game writes when one looks at it
--- ("$G1E_ia_WindowOpen", "Klappfenster schliessen").
local function isCabDoor(item)
	for _, sequence in ipairs(item.cabAnimSequences or {}) do
		local text = string.lower(tostring(sequence.doorStateText or ""));
		if string.find(text, "window", 1, true) or string.find(text, "fenster", 1, true) then
			return false;
		end;
	end;
	return true;
end;

--- What a request means on a composition whose cars are counted from end f: vehicle, item.
--- nil: no such thing, it has no body here, or it is a cab's.
---@param nobodyDrives boolean|nil a cab's doors may be used, too
local function find(composition, f, use, nobodyDrives)
	local vehicles = composition:getVehicles();
	local vehicle = vehicles[f > 0 and use.car or #vehicles + 1 - use.car];
	if vehicle == nil or not hasBody(vehicle) then
		return nil;
	end;
	local item = nil;
	if use.kind == MP_Use.DOOR then
		local entry = MP_Doors.layout(composition, f)[use.car].sides[use.side == 1 and LEFT or RIGHT][use.index];
		item = entry ~= nil and entry.door or nil;
	elseif use.kind == MP_Use.WINDOW or use.kind == MP_Use.CAB_DOOR then
		local doorManager = MP_Vehicle.component(vehicle, DoorManager);
		item = doorManager ~= nil and doorManager.cabDoors ~= nil and doorManager.cabDoors[use.index] or nil;
	elseif use.kind == MP_Use.SEAT then
		item = MP_Use.seats(vehicle)[use.index];
	end;
	if item == nil or MP_Use.isCab(vehicle, use.kind, use.index, item) ~= (use.kind == MP_Use.CAB_DOOR) then
		return nil;
	elseif use.kind == MP_Use.CAB_DOOR and not (nobodyDrives and isCabDoor(item)) then
		return nil;
	end;
	return vehicle, item;
end;

local function stateOf(kind, item)
	if kind == MP_Use.DOOR then
		return (item.animTimeTarget or 0) > 0.5 and 1 or 0;
	elseif kind == MP_Use.SEAT then
		return MP_Use.seatState(item);
	end;
	return item.doorStateIndex or 1;
end;

--- Brings a thing into a state; it may take several calls. A door has to be unlocked (carryOut).
local function bring(kind, item, state)
	if kind == MP_Use.DOOR then
		if state == 1 then
			item:openDoor();
		else
			-- as its own button does it: without the warning of a train that is about to leave
			(item.closeDoorByPassenger or item.closeDoorWithoutWarning or item.closeDoor)(item);
		end;
	elseif kind == MP_Use.SEAT then
		MP_Use.stepSeat(item, state);
	elseif state <= #(item.cabAnimSequences or {}) then
		MP_Vehicle.stepCabDoor(item, state);
	end;
end;

---------------------------------------------------------------------------------------
-- asking

--- Whether the player's own click on a thing still waits for its answer. `state`: what the
--- driver (or the server) has it like now. From the click until something came of it, it waits too
--- (asked.state false): else the driver's state could undo it before the request is sent.
---@return boolean waiting, boolean refused
function MP_Use.isWaiting(item, state)
	local asked = item.mpAsked;
	if asked == nil then
		return false, false;
	elseif asked.state == state then
		item.mpAsked = nil;
		return false, false;
	elseif now() < asked.till then
		return true, false;
	end;
	item.mpAsked = nil;
	if asked.state then
		MP_Use.stats.undone = MP_Use.stats.undone + 1;
	end;
	return false, true;
end;

local function keyOf(use)
	return use.kind .. ":" .. use.car .. ":" .. use.index;
end;

--- What to call a thing: the fields of a request, or nil (not known from which end the driver counts).
local function nameOf(puppet, train, vehicle, kind, index, item)
	local composition, f = puppet.composition, 1;
	if train.driverId ~= nil then
		f = MP_Doors.frameFor(puppet.controller, train);
	end;
	if f == nil then
		return nil;
	end;
	local vehicles = composition:getVehicles();
	local use = { trainId = train.id, car = nil, kind = kind, side = 0, index = index };
	for i = 1, #vehicles do
		if vehicles[f > 0 and i or #vehicles + 1 - i] == vehicle then
			use.car = i;
		end;
	end;
	if kind == MP_Use.DOOR and use.car ~= nil then
		use.index = nil;
		for side, list in pairs(MP_Doors.layout(composition, f)[use.car].sides) do
			for k, entry in ipairs(list) do
				if entry.door == item then
					use.side, use.index = side == LEFT and 1 or 2, k;
				end;
			end;
		end;
	end;
	return use.car ~= nil and use.index ~= nil and use or nil;
end;

--- How the others have a thing, or nil: not known.
local function toldState(train, use)
	if train.driverId == nil then
		local used = train.used ~= nil and train.used[keyOf(use)] or nil;
		return used ~= nil and used.state or nil;
	elseif use.kind == MP_Use.DOOR then
		local car = train.doorMirror ~= nil and train.doorMirror.cars[use.car] or nil;
		local mask = car ~= nil and (use.side == 1 and car.left or car.right) or nil;
		return mask ~= nil and math.floor(mask / 2 ^ (use.index - 1)) % 2 or nil;
	end;
	local car = train.vehicleMirror ~= nil and train.vehicleMirror[MP_Vehicle.LEVEL_EXTERIOR][use.car] or nil;
	local entry = car ~= nil and car[(use.kind == MP_Use.SEAT and "a" or "d") .. use.index] or nil;
	return entry ~= nil and entry.num or nil;
end;

--- The player changed a thing on a train they don't drive: tells the server.
local function ask(puppet, train, vehicle, thing, before, state)
	local use = nameOf(puppet, train, vehicle, thing.kind, thing.index, thing.item);
	local asked = thing.item.mpAsked;
	if asked ~= nil and asked.state then
		if asked.state == state then
			return;
		end;
	elseif use == nil or toldState(train, use) == state then
		thing.item.mpAsked = nil;
		return;		-- the others have it like that already (it was theirs)
	end;
	if use == nil then
		return;
	end;
	use.state = state;
	if train.driverId ~= nil or thing.kind ~= MP_Use.DOOR then
		thing.item.mpAsked = { state = state, till = now() + MP_Use.ASK_TIME };
	end;
	if train.driverId == nil and thing.kind ~= MP_Use.DOOR then
		-- without an answer it goes back to this
		train.used = train.used or {};
		train.used[keyOf(use)] = train.used[keyOf(use)] or { car = use.car, kind = use.kind, side = 0, index = use.index, state = before };
	end;
	MP_Net:sendReliable(MP_Session.server.connection, MP_Msg.PLAYER_USE, use);
	MP_Use.stats.asked = MP_Use.stats.asked + 1;
end;

---------------------------------------------------------------------------------------
-- what the player clicks on

--- Calls visit(interactable, info) for everything in a car that can be clicked on. info: things
--- (what a click may change: { kind, index, item }), isCab, isSeat (a driver's seat), isButton.
local function eachInteractable(vehicle, visit)
	local doorManager = MP_Vehicle.component(vehicle, DoorManager);
	local doors = {};
	for index, door in ipairs(doorManager ~= nil and doorManager.passengerDoors or {}) do
		local thing = { kind = MP_Use.DOOR, index = index, item = door };
		table.insert(doors, thing);
		for _, interactable in ipairs(door.doorInteractables or {}) do
			visit(interactable, { things = { thing } });
		end;
	end;
	for index, door in ipairs(doorManager ~= nil and doorManager.cabDoors or {}) do
		local isCab = MP_Use.isCab(vehicle, MP_Use.WINDOW, index, door);
		local info = { things = { { kind = isCab and isCabDoor(door) and MP_Use.CAB_DOOR or MP_Use.WINDOW, index = index, item = door } }, isCab = isCab };
		if door.interactable ~= nil then
			visit(door.interactable, info);
		end;
		for _, alias in ipairs(door.interactableAliases or {}) do
			visit(alias, info);
		end;
	end;
	local known = {};
	for index, seat in ipairs(MP_Use.seats(vehicle)) do
		known[seat.thing.animInteractable] = true;
		visit(seat.thing.animInteractable, { things = { { kind = MP_Use.SEAT, index = index, item = seat } }, isCab = MP_Use.isCab(vehicle, MP_Use.SEAT, index, seat) });
	end;
	for _, cab in ipairs(vehicle.cabs or {}) do
		for _, item in pairs(cab.interactables or {}) do
			if type(item) == "table" then
				known[item] = true;
				visit(item, { things = {}, isCab = item ~= cab.iaCabSeat });
			end;
		end;
	end;
	local component = MP_Vehicle.component(vehicle, InteractableComponent);
	for _, item in pairs(component ~= nil and component.vehicleInteractables or {}) do
		if type(item) == "table" and not known[item] then
			-- sun visors, blinds; ladders lead into the train, they stay
			local distance = cabDistance(vehicle, placeOf(item, "getLocation"));
			local isCab = distance ~= nil and distance <= MP_Use.CAB_REACH and not MP_Vehicle.isA(item, InteractableLadder);
			local isButton = MP_Vehicle.isA(item, InteractableButton);
			visit(item, { things = isButton and not isCab and doors or {}, isCab = isCab, isButton = isButton });
		end;
	end;
end;

--- What we know of an interactable: info of eachInteractable with trainId and vehicle, or nil when
--- it isn't one of a server train. Looked for once.
function MP_Use.lookUp(interactable)
	local info = interactable.mpUse;
	if info ~= nil and (info.vehicle ~= nil or now() < info.till) then
		return info.vehicle ~= nil and info or nil;
	end;
	for trainId, puppet in pairs(MP_Puppets.puppets) do
		if not puppet.composition.killPending then
			for _, vehicle in ipairs(puppet.composition:getVehicles()) do
				if hasBody(vehicle) then
					eachInteractable(vehicle, function(item, found)
						if item == interactable then
							found.trainId, found.vehicle = trainId, vehicle;
							interactable.mpUse = found;
						end;
					end);
				end;
			end;
		end;
	end;
	if interactable.mpUse == info then
		interactable.mpUse = { till = now() + 2 };		-- nothing of a train; perhaps it is only being built
		return nil;
	end;
	return interactable.mpUse;
end;

--- The player looks at an interactable, or clicks on it. Returns true: not theirs to use.
function MP_Use.onLook(interactable, isClick)
	local info = MP_Use.lookUp(interactable);
	local puppet = info ~= nil and MP_Puppets.puppets[info.trainId] or nil;
	local train = info ~= nil and MP_World.trains[info.trainId] or nil;
	if puppet == nil or train == nil or puppet.driven or train.driverId == myPlayerId() then
		return false;
	end;
	if info.isCab then
		local thing = info.things[1];
		if drivenByOther(train) or thing == nil or thing.kind ~= MP_Use.CAB_DOOR then
			if isClick then
				MP_Use.stats.blocked = MP_Use.stats.blocked + 1;
			end;
			return true;
		end;
	end;
	if isClick and #info.things > 0 then
		local watch = { interactable = interactable, info = info, seen = {}, changed = false };
		for i, thing in ipairs(info.things) do
			watch.seen[i] = stateOf(thing.kind, thing.item);
			if thing.kind == MP_Use.SEAT then
				MP_Use.moving[thing.item.thing] = thing.item;
			end;
			if drivenByOther(train) and not info.isButton and (thing.item.mpAsked == nil or not thing.item.mpAsked.state) then
				thing.item.mpAsked = { state = false, till = now() + MP_Use.ASK_TIME };
			end;
		end;
		for i = #MP_Use.watches, 1, -1 do
			if MP_Use.watches[i].interactable == interactable then
				table.remove(MP_Use.watches, i);		-- clicked again: what changed so far was told
			end;
		end;
		table.insert(MP_Use.watches, watch);
	end;
	return false;
end;

--- Follows a click. Returns false when nothing more can come of it.
local function follow(watch, dt)
	local info = watch.info;
	local puppet, train = MP_Puppets.puppets[info.trainId], MP_World.trains[info.trainId];
	if puppet == nil or train == nil or puppet.driven or puppet.composition.killPending or not hasBody(info.vehicle) then
		return false;
	end;
	if watch.over == nil and g_interactableManager.interactable ~= watch.interactable then
		watch.over = now();
	end;
	local thing = info.things[1];
	if drivenByOther(train) then
		if thing.kind == MP_Use.DOOR and not info.isButton and MP_Vehicle.isA(watch.interactable, InteractableButton)
			and not puppet.composition:allowUserInteractions() then
			watch.interactable:updateKeyInput(dt, false);		-- the close button: the game leaves it dead on such a train
		elseif thing.kind == MP_Use.WINDOW and watch.over ~= nil and not watch.changed and not watch.stepped and now() - watch.over > 0.1 then
			-- some windows only move where the player may use the train (VehicleCabDoor.blockInteraction)
			watch.stepped = true;
			if thing.item.doorStateIndex == watch.seen[1] and thing.item.isUnlocked ~= false then
				thing.item:evaluateInteraction();
			end;
		end;
	end;
	for i, t in ipairs(info.things) do
		local state = stateOf(t.kind, t.item);
		local before = watch.seen[i];
		if state ~= before then
			watch.seen[i], watch.changed = state, true;
			ask(puppet, train, info.vehicle, t, before, state);
		end;
	end;
	if watch.over == nil or now() - watch.over < (info.isButton and MP_Use.BUTTON_TIME or MP_Use.WATCH_TIME) then
		return true;
	end;
	if thing.item.mpAsked ~= nil and not thing.item.mpAsked.state then
		thing.item.mpAsked = nil;		-- nothing came of it
	end;
	return false;
end;

--- Sees what the player clicks on before the game does (once per manager), also touch screens:
--- those the game leaves to the engine (InteractableManager.updateInteractables).
function MP_Use.wrapInteraction()
	if MP_Use.hitWidget == nil and WidgetInteractionComponent ~= nil and WidgetInteractionComponent.hitWidget ~= nil then
		MP_Use.hitWidget = WidgetInteractionComponent.hitWidget;
		WidgetInteractionComponent.hitWidget = function(...)
			local ok, mayTouch = pcall(MP_Use.mayTouch);
			if not ok then
				MP_Use.fail(mayTouch);
			elseif not mayTouch then
				MP_Use.stats.blocked = MP_Use.stats.blocked + 1;
				return;
			end;
			return MP_Use.hitWidget(...);
		end;
	end;
	local manager = g_interactableManager;
	if manager == nil or manager.mpUseWrapped then
		return;
	end;
	manager.mpUseWrapped = true;
	local onInteraction = manager.onInteraction;
	manager.onInteraction = function(self, meshId, boneName, isHovered, isFocused, ...)
		local interactable = meshId ~= nil and self:getInteractable(meshId, boneName) or nil;
		if interactable ~= nil then
			local ok, notTheirs = pcall(MP_Use.onLook, interactable, isFocused == true);
			if not ok then
				MP_Use.fail(notTheirs);
			elseif notTheirs then
				meshId, boneName = nil, nil;		-- as if there were nothing
			end;
		end;
		return onInteraction(self, meshId, boneName, isHovered, isFocused, ...);
	end;
end;

---------------------------------------------------------------------------------------
-- what others did

--- TRAIN_USE: somebody asked for it, and the server let it pass.
function MP_Use.receive(train, data, myId)
	if train == nil or train.driverId ~= nil and train.driverId ~= myId then
		return;
	end;
	MP_Use.stats.received = MP_Use.stats.received + 1;
	MP_Use.stepTimer = 0;		-- at once: somebody may be about to walk through
	local use = { car = data.car, kind = data.kind, side = data.side, index = data.index, state = data.state, till = now() + MP_Use.DO_TIME };
	if train.driverId ~= nil then
		use.trainId = train.id;
		table.insert(MP_Use.orders, use);
	elseif use.kind == MP_Use.DOOR then
		train.doorUses = train.doorUses or {};
		table.insert(train.doorUses, use);
	else
		train.used = train.used or {};
		train.used[keyOf(use)] = use;
	end;
end;

--- Does what is asked for as far as it goes now. Returns true: done, or never.
local function carryOut(composition, use)
	local _, item = find(composition, 1, use);
	if item == nil or use.kind == MP_Use.DOOR and not item.isUnlocked then
		MP_Use.stats.refused = MP_Use.stats.refused + 1;
		return true;
	elseif stateOf(use.kind, item) ~= use.state then
		bring(use.kind, item, use.state);
		if stateOf(use.kind, item) ~= use.state then
			return now() >= use.till;
		end;
	end;
	MP_Use.stats.done = MP_Use.stats.done + 1;
	return true;
end;

--- The later of two requests for the same thing counts.
local function carryOutAll(composition, uses)
	local latest = {};
	for i = #uses, 1, -1 do
		local use = uses[i];
		local key = keyOf(use) .. ":" .. use.side;
		if latest[key] or carryOut(composition, use) then
			table.remove(uses, i);
		end;
		latest[key] = true;
	end;
end;

--- The train the player here drives: what the others asked for.
local function updateOrders()
	if #MP_Use.orders == 0 then
		return;
	end;
	local driving = MP_Takeover.driving;
	for i = #MP_Use.orders, 1, -1 do
		if driving == nil or MP_Use.orders[i].trainId ~= driving.trainId then
			table.remove(MP_Use.orders, i);
		end;
	end;
	if driving ~= nil and not driving.composition.killPending then
		carryOutAll(driving.composition, MP_Use.orders);
	end;
end;

--- A train nobody drives departs: its cabs' doors are closed, whoever left them open. They can be
--- opened again on the way, as far as the game lets one.
local function closeCabDoors(puppet, train)
	if train.closingCabs == nil then
		train.closingCabs = {};
		for key, use in pairs(train.used or {}) do
			if use.kind == MP_Use.CAB_DOOR then
				train.used[key] = nil;
			end;
		end;
		for _, vehicle in ipairs(puppet.composition:getVehicles()) do
			local doorManager = hasBody(vehicle) and MP_Vehicle.component(vehicle, DoorManager) or nil;
			for index, door in ipairs(doorManager ~= nil and doorManager.cabDoors or {}) do
				if MP_Use.isCab(vehicle, MP_Use.CAB_DOOR, index, door) and isCabDoor(door) then
					door.mpAsked = nil;
					table.insert(train.closingCabs, { vehicle = vehicle, door = door });
				end;
			end;
		end;
	end;
	for i = #train.closingCabs, 1, -1 do
		local closing = train.closingCabs[i];
		if not hasBody(closing.vehicle) or stateOf(MP_Use.CAB_DOOR, closing.door) == 1 then
			table.remove(train.closingCabs, i);
		else
			bring(MP_Use.CAB_DOOR, closing.door, 1);		-- waits while it still moves
		end;
	end;
	if #train.closingCabs == 0 then
		train.closingCabs, train.leaves = nil, nil;
	end;
end;

--- A train nobody drives: windows and seats as they were left, doors as asked for.
local function updateTrain(puppet, train)
	if train.leaves then
		closeCabDoors(puppet, train);
	end;
	if train.doorUses ~= nil then
		if train.doors == "open" and #train.doorUses > 0 then
			carryOutAll(puppet.composition, train.doorUses);
		else
			train.doorUses = nil;		-- it is leaving
		end;
	end;
	for _, use in pairs(train.used or {}) do
		local _, item = find(puppet.composition, 1, use, true);
		if item ~= nil and not MP_Use.isWaiting(item, use.state) and stateOf(use.kind, item) ~= use.state then
			bring(use.kind, item, use.state);
		end;
	end;
end;

---------------------------------------------------------------------------------------

function MP_Use.fail(err)
	if not MP_Use.warned then
		MP_Use.warned = true;
		log("Error: %s", tostring(err));
	end;
end;

function MP_Use:step(dt)
	self.wrapInteraction();
	for i = #self.watches, 1, -1 do
		local ok, more = pcall(follow, self.watches[i], dt);
		if not ok then
			self.fail(more);
		end;
		if not ok or not more then
			table.remove(self.watches, i);
		end;
	end;
	moveSeats(dt);
	self.stepTimer = (self.stepTimer or 0) - dt;
	if self.stepTimer > 0 then
		return;
	end;
	self.stepTimer = self.STEP_INTERVAL;
	updateOrders();
	for id, train in pairs(MP_World.trains) do
		if train.driverId == nil and (train.used ~= nil or train.doorUses ~= nil or train.leaves) then
			local puppet = MP_Puppets.puppets[id];
			if puppet ~= nil and not puppet.driven and not puppet.composition.killPending then
				updateTrain(puppet, train);
			end;
		end;
	end;
end;

function MP_Use:updateNoPause(dt)
	if MP_Session.state ~= "connected" or MP_Session.server == nil or not MP_Puppets.isActive() then
		self.watches, self.orders = {}, {};
		return;
	end;
	local ok, err = pcall(self.step, self, dt);
	if not ok then
		self.fail(err);
	end;
end;

function MP_Use.getStatusText()
	local s = MP_Use.stats;
	return string.format("use: asked %d, undone %d, received %d, done %d, refused %d, blocked %d",
		s.asked, s.undone, s.received, s.done, s.refused, s.blocked);
end;

MP_Gate.addListener(MP_Use);
