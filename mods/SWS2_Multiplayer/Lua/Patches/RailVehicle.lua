--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/RailVehicle.lua
--
-- Mirrored gauges, and every press of a horn is noted.
--
-- Patched game code, to be checked after a game update:
--   AnalogGauge: updateGauge, _valueLast, _delay, animInstance, boneName, poseMin, poseMax
--   AudioManager (and the DT4's component): setHornState (on the instance)
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Vehicle ~= nil and MP_Vehicle.internal ~= nil then

local now = MP_Vehicle.internal.now;
local component = MP_Vehicle.internal.component;

local function patchGauges()
	if AnalogGauge == nil or AnalogGauge.mpOriginalUpdate ~= nil then
		return;
	end;
	local original = AnalogGauge.updateGauge;
	AnalogGauge.mpOriginalUpdate = original;
	AnalogGauge.updateGauge = function(self, targetValue, dt, debug)
		local mirrored = self.mpMirror;
		if mirrored == nil then
			return original(self, targetValue, dt, debug);
		end;
		self.mpUpdatedAt = MP_Net.now();
		self._valueLast = timeLerp(self._valueLast or 0, mirrored, self._delay or 0.5, dt or 0);
		AnimInstance.setBoneTransform(self.animInstance, self.boneName, Transform.lerp(self.poseMin, self.poseMax, self._valueLast));
	end;
end;

--- Notes every press and release of a car's horn from now on: the vehicle's scripts call
--- setHornState of its component. Looking at the horn once a frame would miss a press that
--- starts and ends in between.
function MP_Vehicle.hookHorn(audio)
	local state = rawget(audio, "mpHorn");
	if state == nil then
		state = { edges = {}, pressed = false };
		local original = audio.setHornState;
		rawset(audio, "mpHorn", state);
		rawset(audio, "setHornState", function(component, isActive, ...)
			local pressed = isActive == true;
			if state.owner ~= nil and state.owner == MP_Takeover.driving and pressed ~= state.pressed then
				state.pressed = pressed;
				table.insert(state.edges, { pressed = pressed, at = now() });
			end;
			return original(component, isActive, ...);
		end);
	end;
	return state;
end;

pcall(patchGauges);

end;
