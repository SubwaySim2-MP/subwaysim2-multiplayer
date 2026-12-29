--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/UBahnSimBerlin_Gesamt.lua
--
-- TEMPORARY WORKAROUND for a bug of the map mod UBahnSimBerlin_Gesamt, until its update is out:
-- MMS:updateAIDisplays (H97) calls methods that no longer exist. The map mod's ticker calls it
-- every frame for every H97 the game doesn't update itself, which floods the log (7,600 to
-- 38,000 errors a session) and lags the game.
--
-- The function is switched off only once it has failed exactly that way, as the map mod's own fix
-- does (SVN r443). A map mod with the fix, or with the display update rebuilt, stays as it is.
--
-- Patched mod code, to be checked after a map mod update:
--   DataTables/Vehicles/H97_01/MMS.lua (older releases: HN_N): MMS.updateAIDisplays
--
-- Remove this file (and its line in mod.lua) once every player has the fixed map mod.
--
--
-- Author:	divadsn
-- Date:	29/12/2026
--
--

MP_GesamtPatch = MP_GesamtPatch or {};

MP_GesamtPatch.MOD		= "UBahnSimBerlin_Gesamt";
MP_GesamtPatch.MISSING	= "_updateZZAInit";

--- The map mod's MMS class, or nil (mod not there, or its vehicles not loaded yet). Mods run in
--- sandboxes; the game's globals, behind ours, hold them under the mod's name.
function MP_GesamtPatch.findMMS()
	local meta = getmetatable(_G);
	local game = meta ~= nil and type(meta.__index) == "table" and meta.__index or _G;
	local mod = game[MP_GesamtPatch.MOD];
	local class = type(mod) == "table" and mod.MMS or nil;
	return type(class) == "table" and class.updateAIDisplays ~= nil and class or nil;
end;

function MP_GesamtPatch.patch(class)
	if class.mpAIDisplaysGuarded then
		return;
	end;
	class.mpAIDisplaysGuarded = true;
	local original = class.updateAIDisplays;
	local broken = false;
	class.updateAIDisplays = function(self, dt)
		if broken then
			return;
		end;
		local ok, err = pcall(original, self, dt);
		if not ok then
			if string.find(tostring(err), MP_GesamtPatch.MISSING, 1, true) == nil then
				error(err, 0);		-- something else: not ours to hide
			end;
			broken = true;
			printf("[MP] Workaround: the far destination update of the H97 is broken in this version of %s, switched off.", MP_GesamtPatch.MOD);
		end;
	end;
end;

--- The class appears when the map's vehicles are loaded, and a new map is a new Lua VM.
function MP_GesamtPatch:updateNoPause(dt)
	if self.done then
		return;
	end;
	local class = self.findMMS();
	if class ~= nil then
		self.done = true;
		self.patch(class);
	end;
end;

MP_Gate.addListener(MP_GesamtPatch);
