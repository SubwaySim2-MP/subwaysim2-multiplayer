--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Seats.lua
--
-- Sitting down in a train as a passenger, which the game itself has only for its AI
-- passengers.
--
-- On foot in a car of a server train (also the own one) a free seat the player looks at is
-- an interactable like the driver's seat: the game's interaction HUD shows "Take a Seat", a
-- click sits down. The game finds its interactables by the mesh and bone in the middle of the
-- view, but passenger seats are only sockets of a mesh of the car. So where the game finds
-- none, InteractableManager:onInteraction is given the seat nearest to the line of view.
-- The key KEY gets up again; it also sits down, without looking at the seat exactly. Sitting:
--   * the seat is reserved in the car as an AI passenger on the way to it does
--     (RailVehicle:reserveSeat), so no one else sits down there
--   * the player's character is attached to the seat, hidden, without collision and movement.
--     It stays the player's and possessed: buttons and the menus work as on foot
--     (PlayerCharacter:update). Only its updateInput is replaced, see MP_Seats:updateInput
--   * the picture comes from the game's free camera (g_cameraHolder), attached to the car body
--     EYE_HEIGHT above the place of a seated passenger, like UBahnSimBerlin_PassengerView's.
--     Its direction (yaw, pitch) is relative to the car, and mouse and keys turn it directly:
--     the engine moves and turns it with the car. The character's own camera can't do that:
--     its direction is one in the world, and every small movement of the car shook the view.
--     Only the view target changes. The free camera is never possessed or active for this
--     (CameraHolder:setActive): with that, getting up in a moving train failed
--   * the photo mode uses the same camera: it gets it as long as it is open
--   * getting up puts the player back to the place in the car where it stood before
-- The seat is left by itself when the car's body goes, the player enters a cab or is
-- teleported (PlayerCharacter:setCurrentUser and :teleportTo of the player's character).
--
-- The others: a seated player reports state 4 (MP_Avatars) with the seat's place in the
-- car. Every client finds its own seat at that place, reserves it for the player and sends
-- away the AI passenger who sits there (AI passengers are each client's own). When two
-- players sit down on the same seat at once, the one with the higher id gets up again.
--
--
-- Author:	divadsn
-- Date:	27/12/2026
--
--

MP_Seats = MP_Seats or {};

MP_Seats.KEY				= "MP_SitDown";
MP_Seats.KEY_GROUP			= "Ingame";		-- where the game's settings list it
MP_Seats.DEFAULT_KEY		= "F";
MP_Seats.DEFAULT_BUTTON		= "Gamepad_DPad_Down";

MP_Seats.EYE_HEIGHT			= 1.25;		-- m: the camera above the place of a seated passenger (its feet); the figures' eyes are at about 1.2 to 1.3
MP_Seats.PITCH_LIMIT		= 80;		-- degrees up and down
MP_Seats.AIM_HEIGHT			= 0.6;		-- m above a seated passenger's feet: the middle of the seat
MP_Seats.AIM_RADIUS			= 0.4;		-- m from there to the line of view, at most
MP_Seats.AIM_INTERVAL		= 0.1;		-- s between looks for the seat in view
MP_Seats.AHEAD				= 0.6;		-- m: the key takes the seat in view, else the seat nearest to the point this far ahead of the player is taken
MP_Seats.REACH				= 1.8;		-- m from the player's feet to the seat, at most
MP_Seats.REACH_Z			= 1.2;		-- m up or down
MP_Seats.SAME_SEAT			= 0.5;		-- m between a reported place and the own seat it is
MP_Seats.HINT_TIME			= 6;		-- s: how to get up
MP_Seats.CHECK_TIME			= 0.5;		-- s after getting up: is the player still there? (log only)
MP_Seats.CHECK_DISTANCE		= 4;		-- m

local MOVE_NONE, MOVE_WALKING = 0, 1;		-- EMovementMode

MP_Seats.seated		= nil;		-- the own player's seat, see sitDown
MP_Seats.aimed		= nil;		-- the free seat in view: { vehicle, seat, place }
MP_Seats.clicked	= false;	-- the player clicked on it

local function log(text, ...)
	MP_Net.log("[Seats] " .. text, ...);
end;

local function vec(x, y, z)
	return Vector3:new(x, y, z);
end;

local function wrapYaw(a)
	return (a + 180) % 360 - 180;
end;

---------------------------------------------------------------------------------------
-- the seats of a car

local places = setmetatable({}, { __mode = "k" });		-- seat -> its place (false: none)

local function computePlace(vehicle, seat)
	local body = vehicle.vehicleBody;
	local loc = vehicle:getSeatLocation(seat);
	local offset = seat.seatOffset or vec(0, 0, 0);
	local forward;
	-- as PAStateSitting attaches the passenger: to the socket, or to the mesh
	if seat.instanceIndex == nil then
		local rotation = SkeletalMeshComponent.getSocketTransform(seat.meshId, seat.socketName).rotation;
		offset = Rotator.transformVector(rotation, offset);
		forward = Rotator.transformVector(rotation, vec(1, 0, 0));
	else
		local rotation = SceneComponent.getRotation(seat.meshId);
		local transform = StaticMeshComponent.getInstanceSocketTransform(seat.meshId, seat.socketName, seat.instanceIndex);
		offset = Rotator.transformVector(rotation, offset);
		forward = Rotator.transformVector(rotation, Rotator.transformVector(transform.rotation, vec(1, 0, 0)));
	end;
	local x, y, z = MP_Avatars.toCar(body, 1, vec(loc.x + offset.x, loc.y + offset.y, loc.z + offset.z), 0);
	local dir = Rotator.inverseTransformVector(Actor.getRotation(body), forward);
	if math.abs(x) > (vehicle:getLength() or 20) * 0.5 + 0.5 or math.abs(y) > 2 or z < -1.5 or z > 4 then
		return false;		-- not in the car: a socket the mesh doesn't have
	end;
	return { x = x, y = y, z = z, yaw = math.deg(math.atan2(dir.y, dir.x)) };
end;

--- The place of a passenger on a seat (its feet), in body coordinates: { x, y, z, yaw } or nil.
function MP_Seats.placeOf(vehicle, seat)
	local place = places[seat];
	if place == nil then
		local ok, result = pcall(computePlace, vehicle, seat);
		place = ok and result or false;
		places[seat] = place;		-- a new body has new seats (RailVehicle:onBodyCreated)
	end;
	return place or nil;
end;

--- The seat of a car (no standing place) with the smallest distance.
---@param getDistance function (seat, place) -> number, nil: not this one
function MP_Seats.nearestSeat(vehicle, getDistance)
	local best, bestPlace, bestDistance = nil, nil, nil;
	for _, seat in ipairs(vehicle.seats or {}) do
		if not seat.isStanding then
			local place = MP_Seats.placeOf(vehicle, seat);
			local distance = place ~= nil and getDistance(seat, place) or nil;
			if distance ~= nil and (bestDistance == nil or distance < bestDistance) then
				best, bestPlace, bestDistance = seat, place, distance;
			end;
		end;
	end;
	return best, bestPlace, bestDistance;
end;

local function flatDistance(place, x, y)
	return math.sqrt((place.x - x) ^ 2 + (place.y - y) ^ 2);
end;

--- What holds a seat in RailVehicle.reservedSeats. The game calls despawn when the car's
--- body goes, MP_Puppets.clearPassengers returnAgent when all get off: players stay.
local function newHolder(onDespawn)
	return {
		isMultiplayerSeat	= true,
		despawn				= onDespawn,
		returnAgent			= function() end,
	};
end;

local function releaseSeat(held)
	if held.vehicle.reservedSeats ~= nil then
		held.vehicle:releaseSeat(held.seat, held.holder);
	end;
end;

---------------------------------------------------------------------------------------
-- the own player

--- The player's character if the player walks around in the multiplayer world.
local function walkingCharacter()
	local scenario = g_scenario;
	if scenario == nil or not MP_Puppets.isActive() or scenario:getLocalPlayerCab() ~= nil then
		return nil;
	end;
	local character = scenario.playerCharacter;
	if character == nil or character.isActive == nil or not character:isActive() then
		return nil;
	end;
	return character;
end;

--- Whether the key is the player's now: no menu, no question, no photo mode, no teleport.
local function isKeyFree()
	local scenario = g_scenario;
	return not MP_GameMode.isMenuOpen(scenario) and scenario.driversViewSettings == nil
		and not (g_cameraHolder ~= nil and g_cameraHolder.isActive)
		and not (scenario.freePlay ~= nil and scenario.freePlay.pendingTeleport ~= nil);
end;

--- The distance of a seat's middle to the line of view (all in body coordinates), or nil.
local function aimDistance(place, eye, dir)
	local x, y, z = place.x - eye.x, place.y - eye.y, place.z + MP_Seats.AIM_HEIGHT - eye.z;
	local along = x * dir.x + y * dir.y + z * dir.z;
	if along <= 0 then
		return nil;
	end;
	local distance = math.sqrt(math.max(0, x * x + y * y + z * z - along * along));
	return distance <= MP_Seats.AIM_RADIUS and distance or nil;
end;

--- The free seat the player would take: vehicle, seat, place; nil: none. The fourth value
--- is the train the player is in, also without a seat.
---@param onlyInView boolean|nil only a seat the player looks at
function MP_Seats.findSeat(character, onlyInView)
	local feet, yaw = MP_Avatars.playerFeet(character), MP_Avatars.playerYaw(character);
	local trainId, _, vehicle = MP_Avatars.findCar(feet);
	if trainId == nil then
		return nil;
	end;
	local body = vehicle.vehicleBody;
	local x, y, z, dir = MP_Avatars.toCar(body, 1, feet, yaw);
	local function inReach(s, p)
		return vehicle:isSeatFree(s) and math.abs(p.z - z) <= MP_Seats.REACH_Z and flatDistance(p, x, y) <= MP_Seats.REACH;
	end;

	local seat, place;
	if g_cameraLocation ~= nil and g_cameraForward ~= nil then
		local ex, ey, ez = MP_Avatars.toCar(body, 1, g_cameraLocation, 0);
		local eye = vec(ex, ey, ez);
		local view = Rotator.inverseTransformVector(Actor.getRotation(body), g_cameraForward);
		seat, place = MP_Seats.nearestSeat(vehicle, function(s, p)
			return inReach(s, p) and aimDistance(p, eye, view) or nil;
		end);
	end;
	if seat == nil and not onlyInView then
		local ax, ay = x + math.cos(math.rad(dir)) * MP_Seats.AHEAD, y + math.sin(math.rad(dir)) * MP_Seats.AHEAD;
		seat, place = MP_Seats.nearestSeat(vehicle, function(s, p)
			return inReach(s, p) and flatDistance(p, ax, ay) or nil;
		end);
	end;
	return seat ~= nil and vehicle or nil, seat, place, trainId;
end;

--- The character's methods that end the sitting: entering a cab (no user), teleports. And its
--- input: seated, it is the view from the seat that turns.
local function wrapCharacter(character)
	if character.mpSeatsWrapped then
		return;
	end;
	character.mpSeatsWrapped = true;
	local setCurrentUser, teleportTo, updateInput = character.setCurrentUser, character.teleportTo, character.updateInput;
	character.updateInput = function(self, dt)
		local seated = MP_Seats.seated;
		if seated == nil or seated.character ~= self then
			return updateInput(self, dt);
		end;
		local ok, err = pcall(MP_Seats.updateInput, MP_Seats, dt);
		if not ok then
			MP_Seats:fail(err);
		end;
	end;
	character.setCurrentUser = function(self, user, ...)
		if user == nil then
			MP_Seats:standUp(true, true);
		end;
		return setCurrentUser(self, user, ...);
	end;
	character.teleportTo = function(self, ...)
		MP_Seats:standUp(true);
		return teleportTo(self, ...);
	end;
end;

---------------------------------------------------------------------------------------
-- the view from the seat

--- The photo mode's screen while it is open (SSB_PhotoMode), else nil.
local function photoMode()
	local screen = g_GUI ~= nil and g_GUI.activeScreen or nil;
	return screen ~= nil and screen._prevPawn ~= nil and screen or nil;
end;

--- The game's camera globals (sound, name tags, photo mode, ...). Assigned in a mod, a global
--- stays in the mod's sandbox: the game's table is behind it.
local function setCameraGlobals(camera, fov)
	local meta = getmetatable(_G);
	local game = meta ~= nil and type(meta.__index) == "table" and meta.__index or _G;
	game.g_cameraLocation	= SceneComponent.getLocation(camera);
	game.g_cameraRotation	= SceneComponent.getRotation(camera);
	game.g_cameraForward	= SceneComponent.getForwardVector(camera);
	game.g_cameraUp			= SceneComponent.getUpVector(camera);
	game.g_cameraRight		= SceneComponent.getRightVector(camera);
	game.g_cameraFOV		= fov;
end;

--- In place of PlayerCharacter:updateInput while seated: turns and zooms the view as that does
--- (same settings), without walking.
function MP_Seats:updateInput(dt)
	local seated, character = self.seated, self.seated.character;
	if not seated.hasView then
		return;		-- the photo mode has it
	end;
	local camera = g_cameraHolder.camera;
	if not (g_GUI:updateToggleMouseCursor() or g_interactableManager:usesMouseInput()) then
		local settings = GameplaySettings;
		local turn = g_inputMapper:getAxisDt("Look_LeftRight", dt) * settings.sensitivity * (settings.invertAxisInputX and -1 or 1);
		local tilt = g_inputMapper:getAxisDt("Look_UpDown", dt) * settings.sensitivity * (settings.invertAxisInputY and -1 or 1);
		local zoom = g_inputMapper:getAxisDt("Walk_Zoom", dt) * settings.zoomSensitivity;
		seated.yaw = wrapYaw(seated.yaw + turn);
		seated.pitch = clamp(seated.pitch + tilt, -self.PITCH_LIMIT, self.PITCH_LIMIT);
		character.zoomTarget = clamp01(character.zoomTarget + 0.1 * zoom);
		Actor.setRelativeRotation(g_cameraHolder, vec(0, seated.pitch, seated.yaw));
	end;

	character.zoomCurrent = lerp(character.zoomTarget, character.zoomCurrent, 0.35);
	local fov = lerp(GameplaySettings.fieldOfView, character.fovZoom, character.zoomCurrent);
	if seated.fov == nil or math.abs(seated.fov - fov) > Camera.FOV_UPDATE_THRESHOLD then
		seated.fov = fov;
		CameraComponent.setFOV(camera, fov);
	end;
	setCameraGlobals(camera, seated.fov);
end;

--- Every frame: the free camera on the seat, unless the photo mode has it.
local function updateView(seated)
	local character, camera = seated.character, g_cameraHolder;
	local photo = photoMode();
	if photo ~= nil then
		if seated.hasView then
			seated.hasView = false;
			Actor.detachFromActor(camera);
			-- it returns to what it found: the character, not the free camera
			photo._prevViewTarget, photo._prevViewCamera = character, character.camera;
		end;
		return;
	end;

	if not seated.hasView then
		seated.hasView, seated.fov = true, nil;
		Actor.attachToComponent(camera, Actor.getRootComponent(seated.body));
		SceneComponent.setActive(camera.camera, true);
	end;
	local place = seated.place;
	Actor.setRelativeLocation(camera, vec(place.x, place.y, place.z + MP_Seats.EYE_HEIGHT));
	Actor.setRelativeRotation(camera, vec(0, seated.pitch, seated.yaw));
	-- also when the game went back to the character's camera (after some menus)
	if GameplayStatics.getViewTarget() ~= camera then
		GameplayStatics.setViewTarget(camera, camera.camera);
	end;
end;

--- Gives the view back to the character. `toCab`: the game changes it.
local function returnView(seated, toCab)
	if not seated.hasView then
		return;		-- the photo mode has it, and returns to the character
	end;
	Actor.detachFromActor(g_cameraHolder);
	if not toCab then
		GameplayStatics.setViewTarget(seated.character, seated.character.camera);
	end;
end;

---------------------------------------------------------------------------------------
-- sitting down and getting up

---@return boolean seated
function MP_Seats:sitDown(character, vehicle, seat, place)
	local body = vehicle.vehicleBody;
	local root = Actor.getRootComponent(body);
	if root == nil or g_cameraHolder == nil then
		return false;
	end;
	wrapCharacter(character);

	local at = character:getLocation();
	local x, y, z = MP_Avatars.toCar(body, 1, at, 0);
	local seated = {
		character	= character,
		vehicle		= vehicle,
		body		= body,
		seat		= seat,
		place		= place,
		stand		= { x = x, y = y, z = z },		-- where it gets up again
		standWorld	= at,
		yaw			= place.yaw,	-- the view's direction, relative to the car
		pitch		= 0,
		hasView		= false,		-- the free camera is on the seat
	};
	seated.holder = newHolder(function()
		self:standUp();
	end);

	self.seated = seated;
	vehicle:reserveSeat(seat, seated.holder);
	CharacterController.setMovementMode(character.controller, MOVE_NONE);
	Actor.setActorEnableCollision(character, false);
	Actor.attachToComponent(character, root);
	Actor.setRelativeRotation(character, vec(0, 0, place.yaw));
	self.gotUp = nil;
	self:hold();
	return true;
end;

--- Every frame while seated.
function MP_Seats:hold()
	local seated = self.seated;
	local character, vehicle, body = seated.character, seated.vehicle, seated.body;
	if vehicle.vehicleBody ~= body then
		self:standUp();
		return;
	end;

	updateView(seated);

	-- the game sets these again whenever it hands the character to the player (menus)
	Actor.setHiddenInGame(character, true);
	Actor.setActorEnableCollision(character, false);
	CharacterController.setMovementMode(character.controller, MOVE_NONE);
	Actor.setRelativeLocation(character, vec(seated.place.x, seated.place.y, seated.place.z + MP_Avatars.FEET_BELOW_LOCATION));

	local stand = seated.stand;
	local _, _, world = MP_Avatars.fromCar(body, 1, stand.x, stand.y, stand.z, 0);
	seated.standWorld = world;

	if vehicle:isSeatFree(seated.seat) then
		vehicle:reserveSeat(seated.seat, seated.holder);
	end;
end;

--- Gets up, if seated.
---@param stay boolean|nil whoever calls places the character itself (cab, teleport)
---@param toCab boolean|nil the player leaves the character: the game changes the view
function MP_Seats:standUp(stay, toCab)
	local seated = self.seated;
	if seated == nil then
		return;
	end;
	self.seated = nil;
	self:hideHint();
	releaseSeat(seated);

	local character = seated.character;
	if not Object.isValid(character.id) then
		return;		-- the map goes
	end;
	if seated.hasView and not toCab then
		local view = SceneComponent.getRotation(g_cameraHolder.camera);
		CharacterController.setControlRotation(character.controller, vec(0, view.y, view.z));		-- looks on in the same direction
	end;
	Actor.detachFromActor(character);
	Actor.setRotation(character, vec(0, 0, MP_Avatars.playerYaw(character)));		-- upright, also in a car on a slope
	if not stay then
		Actor.setLocation(character, seated.standWorld);
		self.gotUp = { seated = seated, time = self.CHECK_TIME };
	end;
	Actor.setHiddenInGame(character, false);
	Actor.setActorEnableCollision(character, true);
	CharacterController.setMovementMode(character.controller, MOVE_WALKING);		-- after the collision: it looks for the floor
	returnView(seated, toCab);
end;

--- A moment after getting up: writes to the log if the player isn't where it got up.
function MP_Seats:checkGotUp(dt)
	local gotUp = self.gotUp;
	gotUp.time = gotUp.time - dt;
	if gotUp.time > 0 then
		return;
	end;
	self.gotUp = nil;
	local seated = gotUp.seated;
	if seated.vehicle.vehicleBody == seated.body then
		local x, y, z = MP_Avatars.toCar(seated.body, 1, seated.character:getLocation(), 0);
		local stand = seated.stand;
		if math.sqrt((x - stand.x) ^ 2 + (y - stand.y) ^ 2 + (z - stand.z) ^ 2) > self.CHECK_DISTANCE then
			log("Got up at %.2f, %.2f, %.2f in the car, but the player is at %.2f, %.2f, %.2f now", stand.x, stand.y, stand.z, x, y, z);
		end;
	end;
end;

--- The own player's place for MP_Avatars.capture while seated, else nil.
function MP_Seats.report()
	local seated = MP_Seats.seated;
	if seated == nil or seated.vehicle.vehicleBody ~= seated.body then
		return nil;
	end;
	local composition = seated.vehicle:getTrainComposition();
	local trainId = composition ~= nil and composition.mpTrainId or nil;
	if trainId == nil then
		return nil;
	end;
	local place = seated.place;
	local _, _, world, yaw = MP_Avatars.fromCar(seated.body, 1, place.x, place.y, place.z, place.yaw);
	local report = { state = MP_Avatars.STATE_SEATED, x = world.x, y = world.y, z = world.z, yaw = yaw, trainId = trainId, car = 1 };
	local f, endLoc = MP_Avatars.frameEnd(composition);		-- the front
	for i, vehicle in ipairs(MP_Avatars.carsFrom(composition, f)) do
		if vehicle == seated.vehicle then
			report.car = i;
		end;
	end;
	report.segment, report.distance = composition:getTrainFront(true, true);
	report.lx, report.ly, report.lz, report.lyaw = MP_Avatars.toCar(seated.body, MP_Avatars.facing(seated.body, endLoc), world, yaw);
	return report;
end;

---------------------------------------------------------------------------------------
-- the other players

--- A remote player's figure sits in a car at `loc` (world): its seat here is taken.
function MP_Seats.holdRemote(remote, vehicle, loc)
	local held = remote.seat;
	local x, y = MP_Avatars.toCar(vehicle.vehicleBody, 1, loc, 0);
	if held ~= nil then
		if held.vehicle == vehicle and held.body == vehicle.vehicleBody and math.abs(held.x - x) < 0.1 and math.abs(held.y - y) < 0.1
			and vehicle.reservedSeats ~= nil and vehicle.reservedSeats[held.seat] == held.holder then
			return;
		end;
		MP_Seats.releaseRemote(remote);
	end;

	local seat, _, distance = MP_Seats.nearestSeat(vehicle, function(_, place)
		return flatDistance(place, x, y);
	end);
	if seat == nil or distance > MP_Seats.SAME_SEAT then
		return;
	end;
	local own = MP_Seats.seated;
	if own ~= nil and own.vehicle == vehicle and own.seat == seat then
		local me = MP_Session.server ~= nil and MP_Session.server.playerId or 0;
		if remote.id > me then
			return;		-- the other one gets up
		end;
		MP_Seats:standUp();
		MP_Seats.showMessage(MP_Texts.get("$MP_Seats_Taken"));
	end;

	-- AI passengers sitting there, or on the way to it; other players (one of them gets up) stay
	local reserved = vehicle.reservedSeats ~= nil and vehicle.reservedSeats[seat] or nil;
	if reserved ~= nil and reserved.isMultiplayerSeat then
		return;
	end;
	for _, passenger in pairs({ (vehicle.passengersBySeat or {})[seat] or false, reserved or false }) do
		if passenger and passenger.returnAgent ~= nil then
			pcall(passenger.returnAgent, passenger);
		end;
	end;

	held = { vehicle = vehicle, body = vehicle.vehicleBody, seat = seat, x = x, y = y };
	held.holder = newHolder(function()
		remote.seat = nil;
	end);
	vehicle:reserveSeat(seat, held.holder);
	remote.seat = held;
end;

function MP_Seats.releaseRemote(remote)
	local held = remote.seat;
	if held ~= nil then
		remote.seat = nil;
		releaseSeat(held);
	end;
end;

---------------------------------------------------------------------------------------
-- the seat in view as an interactable

local SEAT_MESH, SEAT_BONE = "MP_Seats", "seat";		-- what it is registered as

--- What InteractableManager and its HUDs ask an interactable (BaseInteractable needs a mesh
--- with an animation instance).
MP_Seats.interactable = {
	getName				= function() return "$SSB_ia_CabSeat"; end,		-- "Take a Seat", as the driver's seat
	getInputInfoState	= function() return nil; end,
	getPositions		= function() return nil; end,
	getPressedKey		= function() return nil; end,
	getLocation			= function() return nil; end,
	-- every frame while the button is held, then once with false
	onFocused			= function(self, isFocused)
		if isFocused and not self.isPressed then
			MP_Seats.clicked = true;
		end;
		self.isPressed = isFocused;
	end,
	getIsFocused		= function(self) return self.isPressed == true; end,
};

--- Gives the game's interaction the seat in view where it has nothing else (once per manager).
local function wrapInteraction()
	local manager = g_interactableManager;
	if manager == nil or manager.mpSeatsWrapped then
		return;
	end;
	manager.mpSeatsWrapped = true;
	manager:registerInteractable(MP_Seats.interactable, SEAT_MESH, SEAT_BONE);
	local onInteraction = manager.onInteraction;
	manager.onInteraction = function(self, meshId, boneName, isHovered, ...)
		-- neither hovered nor a mesh: the button is up, or a menu is open
		if MP_Seats.aimed ~= nil and (isHovered or meshId ~= nil) and self:getInteractable(meshId, boneName) == nil then
			meshId, boneName = SEAT_MESH, SEAT_BONE;
		end;
		return onInteraction(self, meshId, boneName, isHovered, ...);
	end;
end;

---------------------------------------------------------------------------------------
-- the key and the messages

--- Adds the key to the game's (once per Lua VM), with what the player set for it before.
function MP_Seats.registerKey()
	if g_inputMapper == nil or g_inputMapper.keys == nil or g_inputMapper.keys[MP_Seats.KEY] ~= nil then
		return;
	end;
	g_inputMapper:addKey(MP_Seats.KEY_GROUP, MP_Seats.KEY, MP_Seats.DEFAULT_KEY, MP_Seats.DEFAULT_BUTTON);
	-- InputMapper:addKey looks this up by the wrong key
	local key = g_inputMapper.keys[MP_Seats.KEY];
	local saved = (g_inputMapper.lastLoadedKeys or {})[MP_Seats.KEY];
	if key ~= nil and saved ~= nil and saved.keyCodes ~= nil then
		for i = 1, 3 do
			key.keyCodes[i] = saved.keyCodes[i];
		end;
	end;
end;

function MP_Seats.showMessage(text)
	pcall(g_scenario.playMessage, g_scenario, { { transcript = text } });
end;

--- A hint with the key, unless the game is saying something. It goes when the game does.
---@return boolean shown
function MP_Seats:showHint(text)
	local scenario = g_scenario;
	if scenario.canPlayNewMessage == nil or not (scenario:canPlayNewMessage(false) or self.hint ~= nil and self.hint == scenario.messageHUD) then
		return false;
	end;
	local icon = g_inputMapper:getIcon(self.KEY);
	self.showMessage(MP_Texts.get(text, icon ~= nil and icon ~= "" and icon or "-"));
	self.hint = scenario.messageHUD;
	if self.hint ~= nil and self.hint.completionTime ~= nil then
		self.hint.completionTime = getTime() + self.HINT_TIME;		-- the game goes by the text's length
	end;
	return true;
end;

function MP_Seats:hideHint()
	local hint = self.hint;
	self.hint = nil;
	if hint ~= nil and g_scenario ~= nil and g_scenario.messageHUD == hint and hint.completionTime ~= nil then
		hint.completionTime = 0;
	end;
end;

function MP_Seats:updateSeated()
	if walkingCharacter() == nil then
		self:standUp(true, true);		-- in a cab, or the map goes
		return;
	end;
	self:hold();
	if self.seated ~= nil and isKeyFree() and g_inputMapper:getKeyDown(self.KEY) then
		self:standUp();
	end;
end;

function MP_Seats:updateOnFoot(dt)
	local clicked, aimed = self.clicked, self.aimed;
	self.clicked = false;
	local character = walkingCharacter();
	if character == nil or not isKeyFree() then
		self.aimed = nil;
		return;
	end;
	wrapInteraction();

	local vehicle, seat, place, trainId;
	if clicked and aimed ~= nil and aimed.vehicle.vehicleBody == aimed.body and aimed.vehicle:isSeatFree(aimed.seat) then
		vehicle, seat, place = aimed.vehicle, aimed.seat, aimed.place;
	elseif g_inputMapper:getKeyDown(self.KEY) then
		vehicle, seat, place, trainId = self.findSeat(character);
		if seat == nil and trainId ~= nil then
			self.showMessage(MP_Texts.get("$MP_Seats_None"));
		end;
	end;
	if seat ~= nil then
		self.aimed = nil;
		if self:sitDown(character, vehicle, seat, place) then
			self:showHint("$MP_Seats_HintStandUp");
		end;
		return;
	end;

	self.aimTimer = (self.aimTimer or 0) - dt;
	if self.aimTimer <= 0 then
		self.aimTimer = self.AIM_INTERVAL;
		vehicle, seat, place = self.findSeat(character, true);
		self.aimed = seat ~= nil and { vehicle = vehicle, body = vehicle.vehicleBody, seat = seat, place = place } or nil;
	end;
end;

--- After an error: never leave the player stuck on a seat.
function MP_Seats:fail(err)
	if not self.warned then
		self.warned = true;
		log("Error: %s", tostring(err));
	end;
	pcall(self.standUp, self);
end;

function MP_Seats:updateNoPause(dt)
	local ok, err = true, nil;
	if self.gotUp ~= nil then
		pcall(self.checkGotUp, self, dt);
	end;
	if self.seated ~= nil then
		self.aimed, self.clicked = nil, false;
		ok, err = pcall(self.updateSeated, self);
	elseif g_scenario ~= nil and g_inputMapper ~= nil and MP_Puppets.isActive() then
		ok, err = pcall(self.updateOnFoot, self, dt);
	end;
	if not ok then
		self:fail(err);
	end;
end;

MP_Gate.addListener(MP_Seats);
