--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/Interaction.lua
--
-- Passengers' clicks are seen first; a seat can be sat on.
--
-- Patched game code, to be checked after a game update:
--   InteractableManager: onInteraction, registerInteractable, getInteractable
--   WidgetInteractionComponent.hitWidget (native)
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Use ~= nil and MP_Use.internal ~= nil then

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

end;

if MP_Seats ~= nil and MP_Seats.internal ~= nil then

local SEAT_MESH = MP_Seats.internal.SEAT_MESH;
local SEAT_BONE = MP_Seats.internal.SEAT_BONE;

--- Gives the game's interaction the seat in view where it has nothing else (once per manager).
function MP_Seats.wrapInteraction()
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

end;
