--
--
-- SWS2_Multiplayer
-- Module MP_Activity.lua
--
-- Tells the server now and then that somebody is at the controls (PLAYER_STATE 2): it
-- removes players who do nothing for a long time (afk_kick), and can't see from outside who
-- looks around on a ride or watches the AI drive.
--
-- Counts as input: a key or button pressed or let go, the mouse, a stick or a hardware
-- throttle that moves. Something that only stays pressed or off its centre doesn't.
--
--
-- Author:	divadsn
-- Date:	27/12/2026
--
--

MP_Activity = MP_Activity or {};

MP_Activity.REPORT_INTERVAL	= 20.0;		-- s between two reports; the first input after a pause is reported at once
MP_Activity.STICK_MOVE		= 0.25;		-- a stick moved this far since the last input
MP_Activity.THROTTLE_MOVE	= 0.05;

MP_Activity.MOUSE_AXES		= { "MouseX", "MouseY", "MouseWheel" };
MP_Activity.STICK_AXES		= { "Gamepad_LeftX", "Gamepad_LeftY", "Gamepad_RightX", "Gamepad_RightY", "Gamepad_LeftTriggerAxis", "Gamepad_RightTriggerAxis" };

--- The pressed keys and buttons; the game lists moved axes there too.
local function getPressedKeys()
	local keys = {};
	for key in string.gmatch(Input.getAllPressedKeys() or "", "%S+") do
		if string.find(string.lower(key), "axis") == nil and string.find(key, "^Gamepad_%a+[XY]$") == nil and string.find(key, "2D$") == nil
			and string.find(key, "^Mouse[XY]$") == nil then
			table.insert(keys, key);
		end;
	end;
	table.sort(keys);
	return table.concat(keys, " ");
end;

--- Did a value change by `step` or more since it last did?
function MP_Activity:hasMoved(name, value, step)
	local last = self.last[name];
	if last == nil or math.abs(value - last) >= step then
		self.last[name] = value;
		return last ~= nil;
	end;
	return false;
end;

--- Any input since the last look?
function MP_Activity:isUsed()
	self.last = self.last or {};
	local used = false;

	local keys = getPressedKeys();
	if keys ~= (self.keys or "") then
		self.keys, used = keys, true;
	end;

	for _, axis in ipairs(self.MOUSE_AXES) do
		used = used or (Input.getAxis(axis) or 0) ~= 0;
	end;
	local mouse = Input.getMousePosition();		-- with a menu open
	if mouse ~= nil then
		used = self:hasMoved("mouseX", mouse.x, 1) or used;
		used = self:hasMoved("mouseY", mouse.y, 1) or used;
	end;

	for _, axis in ipairs(self.STICK_AXES) do
		used = self:hasMoved(axis, Input.getAxis(axis) or 0, self.STICK_MOVE) or used;
	end;
	if g_inputMapper ~= nil then
		used = self:hasMoved("throttle", (g_inputMapper:getAxis("Cab_lvThrottle", nil, true)), self.THROTTLE_MOVE) or used;
	end;
	return used;
end;

function MP_Activity:updateNoPause(dt)
	if MP_Session.state ~= "connected" or MP_Session.loading then
		return;
	end;
	local now = MP_Net.now();
	if self.reportedAt ~= nil and now - self.reportedAt < self.REPORT_INTERVAL then
		return;
	end;
	local ok, used = pcall(self.isUsed, self);
	if not ok then
		if not self.warned then
			self.warned = true;
			MP_Net.log("MP_Activity: %s", tostring(used));
		end;
		used = true;		-- rather nobody removed than somebody who plays
	end;
	if used then
		self.reportedAt = now;
		MP_Session:sendActive();
	end;
end;

MP_Gate.addListener(MP_Activity);
