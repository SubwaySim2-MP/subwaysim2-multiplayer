--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/Coupling.lua
--
-- No coupling and uncoupling in multiplayer, but where the server has it planned (MP_Coupling).
--
-- Patched game code, to be checked after a game update:
--   RailVehicle: requestUncouple, setElectricalCouplingTarget, onVehicleHit
--   CouplingComponent, AL1_CouplingComponent: onCouplingClicked, onConnectorClicked, onConnectorOpened
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_GameMode ~= nil and MP_GameMode.internal ~= nil then

--- Blocks what a player can do to couple or uncouple, in the multiplayer scenario only (the
--- classes stay patched for the Lua VM's life). What the game itself does with a train
--- (TrainComposition: coupleCompositions, splitComposition, onVehiclesCoupled) stays as it is.
function MP_GameMode.blockCoupling()
	if RailVehicle == nil or RailVehicle.mpCouplingBlocked then
		return;
	end;
	RailVehicle.mpCouplingBlocked = true;
	local function isBlocked()
		return MP_GameMode.isMultiplayerScenario(g_scenario);
	end;

	-- every button and key that separates a train ends here (BaseCab:detachVehicle,
	-- RailVehicle:detach, the DT4's key, the LB6's buttons outside)
	local requestUncouple = RailVehicle.requestUncouple;
	RailVehicle.requestUncouple = function(vehicle, isFrontTC, ...)
		if not isBlocked() or MP_Coupling ~= nil and MP_Coupling.uncoupling then
			return requestUncouple(vehicle, isFrontTC, ...);
		end;
		if vehicle:getNeighborVehicle(isFrontTC) ~= nil then
			MP_GameMode.refuseCoupling();
		end;
		return false;
	end;

	-- only the electrical coupling: the DT4's button, key and MMI. Connecting stays.
	local setElectricalCouplingTarget = RailVehicle.setElectricalCouplingTarget;
	RailVehicle.setElectricalCouplingTarget = function(vehicle, isFrontTC, isConnected, ...)
		if isConnected or not isBlocked() then
			return setElectricalCouplingTarget(vehicle, isFrontTC, isConnected, ...);
		end;
		if vehicle:getNeighborVehicle(isFrontTC) ~= nil then
			MP_GameMode.refuseCoupling();
		end;
	end;

	-- Driving into a train. The game asks allowCouplingOnContact only below MIN_COUPLE_SPEED
	-- and couples at any higher speed. Here it stays a push (nil: the caller's performImpact),
	-- or a collision as in the game. No message: a bump can't be told from an attempt to couple.
	local onVehicleHit = RailVehicle.onVehicleHit;
	RailVehicle.onVehicleHit = function(vehicle, isFront, hitVehicle, hitFront, speedDifference, ...)
		if not isBlocked() then
			return onVehicleHit(vehicle, isFront, hitVehicle, hitFront, speedDifference, ...);
		end;
		if MP_Coupling ~= nil then
			if MP_Coupling:allowsContact(vehicle, hitVehicle) then
				if MP_Coupling:isTooFast(vehicle:getTrainComposition(), isFront, speedDifference) then
					return true;		-- no push either: the unit stays where it is
				end;
				return onVehicleHit(vehicle, isFront, hitVehicle, hitFront, speedDifference, ...);
			elseif MP_Coupling:allowsContact(hitVehicle, vehicle) then
				return true;		-- the unit looks first: it waits for the train, which takes it in
			end;
		end;
		if speedDifference > RailVehicle.MAX_COUPLE_SPEED / 3.6 then
			vehicle:getTrainComposition():onCollided(hitVehicle, hitFront);
		end;
		return nil;
	end;

	-- by hand between the cars: screw coupling, hoses, valves. The AL1's component (also the
	-- LB6's) has its own onCouplingClicked for the voltage cable.
	for _, class in pairs({ CouplingComponent or false, AL1_CouplingComponent or false }) do
		for _, name in ipairs({ "onCouplingClicked", "onConnectorClicked" }) do
			local onClicked = class and rawget(class, name);
			if onClicked then
				class[name] = function(component, isDown, ...)
					if not isBlocked() then
						return onClicked(component, isDown, ...);
					end;
					if isDown then
						MP_GameMode.refuseCoupling();
					end;
				end;
			end;
		end;
		local onConnectorOpened = class and rawget(class, "onConnectorOpened");
		if onConnectorOpened then
			class.onConnectorOpened = function(component, ...)
				if not isBlocked() then
					return onConnectorOpened(component, ...);
				end;
				component:updateValves();		-- the player has turned it already: back
				MP_GameMode.refuseCoupling();
			end;
		end;
	end;
end;

end;
