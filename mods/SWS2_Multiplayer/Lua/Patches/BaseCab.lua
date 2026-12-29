--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/BaseCab.lua
--
-- The cab's driver figure is the remote player's character.
--
-- Patched game code, to be checked after a game update:
--   RailVehicle: BaseCab updateCharacterVisibility, createDriverActor, despawnDriverActor, _driverDataTable,
--     _driverClothingOverride, _driverIsRandom, driverActor, driverCharacter, currentUser
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Avatars ~= nil and MP_Avatars.internal ~= nil then

local function patchCabDriver()
	if BaseCab == nil or BaseCab.mpOriginalCharacterVisibility ~= nil then
		return;
	end;
	local original = BaseCab.updateCharacterVisibility;
	BaseCab.mpOriginalCharacterVisibility = original;
	BaseCab.updateCharacterVisibility = function(self, isPlayerEntered)
		local want = self.mpDriverCharacter;
		if want ~= nil and self.currentUser == nil and self.driverCharacter ~= nil and self._driverDataTable ~= want then
			local mapName = g_scenario ~= nil and g_scenario.mapName or nil;
			local ok = pcall(function()
				self:despawnDriverActor();
				self:createDriverActor(want, mapName);
			end);
			if ok then
				-- what the original keeps as long as no player uses the cab
				self._driverDataTable, self._driverClothingOverride, self._driverIsRandom = want, mapName, true;
			end;
		end;
		original(self, isPlayerEntered);
		if self.currentUser ~= nil or self.driverActor == nil or not Object.isValid(self.driverActor.id) then
			return;
		end;
		local ok, shown = pcall(MP_Avatars.showsDriver, self);
		if ok and shown ~= nil then
			Actor.setHiddenInGame(self.driverActor, not shown);
			SceneComponent.setVisibility(self.driverCharacter, shown);
		end;
	end;
end;

pcall(patchCabDriver);

end;
