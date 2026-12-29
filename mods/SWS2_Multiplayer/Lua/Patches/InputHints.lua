--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/InputHints.lua
--
-- WORKAROUND for a bug of the game (seen in singleplayer without this mod, 29/12/2026): no hints
-- for levers and switches that have nothing to do with the player. Remove once the game is fixed.
--
-- Levers, switches and buttons put their hint on the screen whenever something moves or creates
-- them, without asking whose they are: a train that loads nearby flashes the hint of its levers.
-- In multiplayer a hint only passes for something in the cab the player sits in, or for what they
-- look at. The first hints dropped are logged with where they came from.
--
-- Patched game code, to be checked after a game update:
--   InteractableManager: updateInteractableInfo, onInteraction (on the instance)
--   AnalogInputDevice, InteractableSwitch, InteractableButton call updateInteractableInfo
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_GameMode ~= nil and MP_GameMode.internal ~= nil then

MP_GameMode.HINT_LOG_MAX	= 10;		-- different things whose dropped hint is logged

--- Is the hint the player's business? `looked`: what the view is on.
local function concernsPlayer(manager, interactable, looked)
	if interactable == looked or interactable == manager.interactable then
		return true;
	end;
	local cab = g_scenario:getLocalPlayerCab();
	for _, item in pairs(cab ~= nil and cab.interactables or {}) do
		if item == interactable then
			return true;
		end;
	end;
	return false;
end;

local function logDropped(seen, interactable)
	local ok, name = pcall(function() return interactable:getName(); end);
	local what = string.format("%s (%s)", tostring(ok and name or "?"), tostring(interactable.boneName or "-"));
	if seen.texts[what] or seen.count >= MP_GameMode.HINT_LOG_MAX then
		return;
	end;
	seen.texts[what] = true;
	seen.count = seen.count + 1;
	local from = debug ~= nil and debug.traceback ~= nil and debug.traceback("", 3) or "";
	MP_Net.log("[Hints] Dropped a stray hint: %s%s", what, from);
end;

--- Once per interactable manager.
function MP_GameMode.installHintFilter()
	local manager = g_interactableManager;
	if manager == nil or manager.mpHintFilter or manager.updateInteractableInfo == nil then
		return;
	end;
	manager.mpHintFilter = true;
	local looked = nil;
	local seen = { texts = {}, count = 0 };

	local onInteraction = manager.onInteraction;
	manager.onInteraction = function(self, meshId, boneName, isHovered, ...)
		if isHovered then
			looked = meshId ~= nil and self:getInteractable(meshId, boneName) or nil;
		end;
		return onInteraction(self, meshId, boneName, isHovered, ...);
	end;

	local updateInfo = manager.updateInteractableInfo;
	manager.updateInteractableInfo = function(self, interactable, ...)
		if interactable ~= nil and MP_GameMode.isMultiplayerScenario(g_scenario) then
			local ok, concerns = pcall(concernsPlayer, self, interactable, looked);
			if ok and not concerns then
				pcall(logDropped, seen, interactable);
				return;
			end;
		end;
		return updateInfo(self, interactable, ...);
	end;
end;

end;
