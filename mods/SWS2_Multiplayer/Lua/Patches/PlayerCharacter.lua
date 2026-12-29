--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/PlayerCharacter.lua
--
-- A seated player looks around; a cab or a teleport ends sitting.
--
-- Patched game code, to be checked after a game update:
--   PlayerCharacter: updateInput, setCurrentUser, teleportTo
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

if MP_Seats ~= nil and MP_Seats.internal ~= nil then

--- The character's methods that end the sitting: entering a cab (no user), teleports. And its
--- input: seated, it is the view from the seat that turns.
function MP_Seats.wrapCharacter(character)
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

end;
