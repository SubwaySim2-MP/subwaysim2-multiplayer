--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/BaseCab.lua
--
-- The cab's driver figure is the remote player's character; a cab the player can't drive says why.
--
-- Patched game code, to be checked after a game update:
--   RailVehicle: BaseCab updateCharacterVisibility, createDriverActor, despawnDriverActor, _driverDataTable,
--     _driverClothingOverride, _driverIsRandom, driverActor, driverCharacter, currentUser, setCurrentUser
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

if MP_Takeover ~= nil and MP_Takeover.internal ~= nil then

--- A cab of a train that also has stand-ins of a missing DLC (A3E with A3L92): the game raises an
--- error there, which the player doesn't see. The way they get to know why nothing happens.
local function patchCabEntry()
	if BaseCab == nil or BaseCab.setCurrentUser == nil or BaseCab.mpOriginalSetCurrentUser ~= nil then
		return;
	end;
	local original = BaseCab.setCurrentUser;
	BaseCab.mpOriginalSetCurrentUser = original;
	BaseCab.setCurrentUser = function(self, user, ...)
		if user ~= nil and MP_GameMode.isMultiplayerScenario(g_scenario) then
			local missing = MP_Dlc.ofComposition(self:getVehicle():getTrainComposition());
			if missing ~= nil then
				g_scenario.freePlay:showMessage(MP_Texts.get("$MP_Takeover_NeedsDlc", MP_Dlc.title(missing)));
				return;
			end;
		end;
		return original(self, user, ...);
	end;
end;

pcall(patchCabEntry);

end;
