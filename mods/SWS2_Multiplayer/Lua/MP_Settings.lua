--
--
-- SubwaySim 2 Multiplayer
-- Module MP_Settings.lua
--
-- The mod's settings, in the game's settings: page System, section Multiplayer. They work in this
-- game only; nothing is sent. The game's SettingsManager keeps them with its own (settings.lua).
--
-- A new setting: a line in MP_Settings.LIST, its texts ui_Settings_system_<name>_title and _desc
-- in MP_Texts, and MP_Settings.get("<name>") where it counts. They are listed in this order.
--
-- When the game saves, it drops settings it doesn't know. So they are added also while the mod is
-- inactive, but hidden, until the multiplayer mode starts (show). One with hidden = true stays
-- hidden there too, and keeps what the player has chosen.
--
--
-- Author:	divadsn
-- Date:	28/12/2026
--
--

MP_Settings = MP_Settings or {};

MP_Settings.CATEGORY	= "system";
MP_Settings.GROUP		= "Multiplayer";		-- ui_Settings_system_Multiplayer
MP_Settings.GAME_GROUP	= "General";			-- for the game's own on that page

local OFF_ON = { { name = "$ui_Settings_Off", value = false }, { name = "$ui_Settings_On", value = true } };

MP_Settings.LIST = {
	{ name = "MP_hearHorns", default = true, values = OFF_ON },		-- the horns of other players' trains (MP_Vehicle)
	{ name = "MP_showFireworks", default = true, values = OFF_ON, hidden = not MP_Config.FIREWORKS },	-- New Year's Eve (MP_Fireworks)
};

local function find(name)
	return g_settingsManager ~= nil and g_settingsManager.allSettings ~= nil and g_settingsManager.allSettings[name] or nil;
end;

--- Adds the settings to the game's, hidden (once per settings manager).
function MP_Settings.register()
	if g_settingsManager == nil or g_settingsManager.allSettings == nil then
		return;
	end;
	for _, entry in ipairs(MP_Settings.LIST) do
		if find(entry.name) == nil then
			g_settingsManager:addSelect(MP_Settings.CATEGORY, entry.name, {
				type		= "select",
				default		= entry.default,
				values		= entry.values,
				relevance	= function() return false; end,
				set			= function() end,		-- get looks at the value itself
			});
			local setting = find(entry.name);
			if setting.currentValue == nil then
				setting.currentValue = setting.default;		-- the game has loaded its settings already
			end;
		end;
	end;
end;

--- The multiplayer mode starts: shows them. The game lists settings without a section after all
--- sections, so its own ones on that page get one too: else they would seem to belong to ours.
function MP_Settings.show()
	MP_Settings.register();
	for _, entry in ipairs(MP_Settings.LIST) do
		local setting = find(entry.name);
		if setting ~= nil and not entry.hidden then
			setting.group, setting.relevance = MP_Settings.GROUP, nil;
		end;
	end;
	for _, setting in pairs(g_settingsManager ~= nil and g_settingsManager.settingsByCategory[MP_Settings.CATEGORY] or {}) do
		setting.group = setting.group or MP_Settings.GAME_GROUP;
	end;
end;

--- What the player has chosen; the default if the game doesn't have the setting.
function MP_Settings.get(name)
	local setting = find(name);
	if setting ~= nil and setting.currentValue ~= nil then
		return setting.currentValue;
	end;
	for _, entry in ipairs(MP_Settings.LIST) do
		if entry.name == name then
			return entry.default;
		end;
	end;
	return nil;
end;

-- not through MP_Gate: also while the mod is inactive. The settings manager may come later than the mods.
MP_Settings.listener = { onStartGame = function() MP_Settings.register(); end };
EventManager.addModListener(MP_Settings.listener);
MP_Settings.register();
