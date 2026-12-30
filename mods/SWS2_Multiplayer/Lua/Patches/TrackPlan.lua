--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/TrackPlan.lua
--
-- The other players in the track plan (MP_TrackPlan), wherever the game shows one.
--
-- Patched game code, to be checked after a game update:
--   SSB_TrackPlanWidget: onPaint
--
--
-- Author:	TheFlash
-- Date:	30/12/2026
--
--

if MP_GameMode ~= nil and MP_GameMode.internal ~= nil then

function MP_GameMode.installTrackPlan()
	local Plan = SSB_TrackPlanWidget;
	if Plan == nil or Plan.mpInstalled then
		return;
	end;
	Plan.mpInstalled = true;
	local onPaint = Plan.onPaint;
	Plan.onPaint = function(widget, ...)
		onPaint(widget, ...);
		if MP_GameMode.isMultiplayerScenario(g_scenario) then
			MP_TrackPlan.paint(widget);
		end;
	end;
end;

end;
