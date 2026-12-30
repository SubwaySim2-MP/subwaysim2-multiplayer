--
--
-- SubwaySim 2 Multiplayer
-- Module MP_ServerBrowser.lua
--
-- The server list behind the main menu's "Multiplayer" tile (Patches/MainMenu): the servers of
-- the local network on the left, the selected one's map and players on the right, Join.
-- It is the game's own scenario selection (SSB_Scenarios with its blueprint), without calling its
-- setGameConfig: a blueprint belongs to one Lua class, so a class of the mod could not use it.
--
-- MP_Session searches as long as the screen is open. The mod may still be inactive then (MP_Gate):
-- the list keeps the search running itself and wakes the mod only when a server is joined.
-- Servers on the internet and ones with a password can't be listed: the game's network only
-- knows broadcasts, their connection goes through the launcher's relay. The list says so. When the
-- player presses Play in the launcher while the list is open, the game joins as in any menu.
--
--
-- Author:	TheFlash
-- Date:	30/12/2026
--
--

MP_ServerBrowser = MP_ServerBrowser or {};

MP_ServerBrowser.RETRY_INTERVAL		= 3.0;		-- s until the network is tried again if it could not be opened
MP_ServerBrowser.DEFAULT_IMAGE		= "/SubwaySim2_Core/UI/MainMenu/Backgrounds/Sandbox.Sandbox";
MP_ServerBrowser.PLAYERS_ICON		= "/SubwaySim2_Core/UI/Icons/Player.Player";

MP_ServerBrowser.screen		= nil;		-- the open SSB_Scenarios instance
MP_ServerBrowser.entries	= {};		-- shown servers in order: { connection, info, button, text }
MP_ServerBrowser.selected	= nil;		-- connection of the focused one

---------------------------------------------------------------------------------------
-- what the list says about a server

local function mapTableOf(info)
	return info.mapName ~= "" and g_contentManager:getDataTable("map", "", info.mapName) or nil;
end;

local function mapTitle(info)
	local mapTable = mapTableOf(info);
	if mapTable ~= nil and mapTable.title ~= nil then
		return g_l10n:get(mapTable.title);
	end;
	return info.mapName ~= "" and info.mapName or "-";
end;

--- Why the player can't join a server, or nil.
---@return string|nil reason
function MP_ServerBrowser.getProblem(info)
	if info.version > MP_Config.PROTOCOL_VERSION then
		return MP_Texts.get("$MP_Browser_ModTooOld");
	elseif info.version < MP_Config.PROTOCOL_VERSION then
		return MP_Texts.get("$MP_Browser_ServerTooOld");
	elseif info.mapName ~= "" and mapTableOf(info) == nil then
		return MP_Texts.get("$MP_Browser_NoMap", info.mapName);
	elseif info.maxPlayers > 0 and info.players >= info.maxPlayers then
		return MP_Texts.get("$MP_Browser_Full");
	end;
	return nil;
end;

local function playersText(info)
	return string.format("%d/%d", info.players, info.maxPlayers);
end;

--- The found servers by name, always in the same order.
local function sortedServers()
	local servers = {};
	for connection, info in pairs(MP_Session.foundServers or {}) do
		table.insert(servers, { connection = connection, info = info });
	end;
	table.sort(servers, function(a, b)
		if a.info.serverName ~= b.info.serverName then
			return a.info.serverName < b.info.serverName;
		end;
		return tostring(a.connection) < tostring(b.connection);
	end);
	return servers;
end;

---------------------------------------------------------------------------------------
-- the screen

function MP_ServerBrowser:open()
	MP_Texts.install();
	if not self.isListening then
		self.isListening = true;
		EventManager.addModListener(self);		-- not through MP_Gate: the mod may be inactive
	end;

	local screen = g_GUI:showScreen(SSB_Scenarios:createNew("MP_ServerBrowser", GUI.Z_ORDER_SCREEN));
	self.screen, self.entries, self.selected = screen, {}, nil;
	self.detailsKey, self.retryAt = nil, 0;

	TextBlock.setText(Widget.getChild(screen.id, "TextBlock"), "$MP_Browser_Title");
	self.scrollBox = FlowWidget.getByName(SSB_ScrollBox, screen.id, "WBP_SSB_ScrollBox")
		:populate(function() end)
		:registerFlow(screen.id);
	SSB_Legend.registerAction(screen.id, EActionKey.Back, EActionText.Back, function()
		g_GUI:showScreen(SSB_MainMenu:createNew("MainMenu", GUI.Z_ORDER_SCREEN));
	end);
	g_UIFlowManager:switchContext(screen.id, self.scrollBox);

	self:search();
	self:refresh();
end;

--- Starts the search unless it runs already or the session is busy (joining).
function MP_ServerBrowser:search()
	if MP_Session.role ~= nil or MP_Net.now() < self.retryAt then
		return;
	end;
	self.noNetwork = not MP_Session:browse();
	if self.noNetwork then
		self.retryAt = MP_Net.now() + self.RETRY_INTERVAL;
	end;
end;

function MP_ServerBrowser:updateNoPause(dt)
	if self.screen == nil then
		return;
	end;
	if g_GUI.activeScreen ~= self.screen or g_scenario ~= nil then
		self.screen, self.scrollBox, self.entries, self.selected = nil, nil, {}, nil;
		MP_Session:stopBrowsing();
		return;
	end;
	if MP_Session.role == "client" then
		return;		-- joining: MP_MenuDialog is in front
	end;
	if not g_GUI:anyPopupActive() then
		self:search();
	end;
	if not MP_Gate.active then
		MP_Session:updateBrowsing(dt);		-- else the session does it itself
	end;
	self:refresh();
end;

--- Brings the list up to date: anew when servers came or went, else only their texts.
function MP_ServerBrowser:refresh()
	local servers = sortedServers();
	local isSame = #servers == #self.entries;
	for i, server in ipairs(servers) do
		isSame = isSame and self.entries[i].connection == server.connection;
	end;
	if isSame then
		for i, server in ipairs(servers) do
			self.entries[i].info = server.info;
			self:updateEntry(self.entries[i]);
		end;
	else
		self:rebuild(servers);
	end;
	self:updateDetails();
end;

function MP_ServerBrowser:rebuild(servers)
	local selected = self.selected;
	self.entries = servers;
	self.scrollBox:populate(function(ownerWidgetId)
		for i, entry in ipairs(servers) do
			entry.button = FlowWidget.create(SSB_ImageButton, ownerWidgetId)
				:setSize(611, 104)
				:setPadding(0, i == 1 and 0 or 10, 0, i == #servers and 0 or 10)
				:setGradient(true, false, true, 0.5)
				:setLockOffset(Vector2:new(245, 0))
				:registerActions({
					FlowWidget.toAction(EActionKey.Select, "$MP_Browser_Join", function()
						self:join(entry);
					end),
				})
				:setFocusCallback(function()
					self.selected = entry.connection;
				end);
			self:updateEntry(entry);
		end;
	end);

	-- stay on the server the player had selected
	local index = servers[1] ~= nil and 1 or nil;
	for i, entry in ipairs(servers) do
		if entry.connection == selected then
			index = i;
		end;
	end;
	self.selected = index ~= nil and servers[index].connection or nil;
	if index ~= nil and index > 1 and self.scrollBox._isFocused then
		self.scrollBox:_setViewIndex(index);
	end;
end;

function MP_ServerBrowser:updateEntry(entry)
	local info = entry.info;
	local isLocked = MP_ServerBrowser.getProblem(info) ~= nil;
	local text = string.format("%s | %s", mapTitle(info), playersText(info));
	local key = table.concat({ info.serverName, text, tostring(isLocked) }, "\n");
	if entry.key == key then
		return;
	end;
	entry.key = key;
	local mapTable = mapTableOf(info);
	entry.button
		:setImage(mapTable ~= nil and (mapTable.newTripPreviewFilename or mapTable.mapPreviewFilename) or self.DEFAULT_IMAGE, false)
		:setText(info.serverName, text, EVerticalAlignment.Top, ETextJustify.Left)
		:setLocked(isLocked);
end;

--- The panel on the right: the selected server, or how to get one into the list.
function MP_ServerBrowser:updateDetails()
	local info;
	for _, entry in ipairs(self.entries) do
		if entry.connection == self.selected then
			info = entry.info;
		end;
	end;

	local title, text, players, image;
	if info ~= nil then
		local mapTable = mapTableOf(info);
		title	= info.serverName;
		text	= MP_Texts.get("$MP_Browser_Details", mapTitle(info), info.players, info.maxPlayers);
		players	= playersText(info);
		image	= mapTable ~= nil and (mapTable.mapPreviewFilename or mapTable.newTripPreviewFilename) or self.DEFAULT_IMAGE;
		local problem = MP_ServerBrowser.getProblem(info);
		if problem ~= nil then
			text = text .. "\n\n" .. problem;
		end;
	elseif self.noNetwork then
		title, text, players, image = "$MP_Browser_NoNetwork", "$MP_Browser_NoNetworkInfo", "", self.DEFAULT_IMAGE;
	else
		title, text, players, image = "$MP_Browser_Searching", "$MP_Browser_Hint", "", self.DEFAULT_IMAGE;
	end;

	local key = table.concat({ title, text, players, image }, "\n");
	if self.detailsKey == key then
		return;
	end;
	self.detailsKey = key;
	FlowWidget.getByName(SSB_ImageButton, self.screen.id, "ImageButton_Scenario")
		:setImage(image, false)
		:setText(title, text, EVerticalAlignment.Bottom, ETextJustify.Center)
		:setSeparator(players, players ~= "" and self.PLAYERS_ICON or "", EHorizontalAlignment.Center)
		:setGradient(true, true, false, 0.5);
end;

---------------------------------------------------------------------------------------
-- joining

--- The name the others see: the one of the career profile, as the game greets the player with,
--- unless the launcher or MP_Config has given one.
function MP_ServerBrowser.useCareerName()
	if MP_Config.PLAYER_NAME ~= nil or g_careerProfile == nil then
		return;
	end;
	local _, name = g_careerProfile:getCharacter();
	if type(name) == "string" and name:match("%S") ~= nil then
		MP_Config.PLAYER_NAME = name;
		MP_Session.playerName = nil;
	end;
end;

function MP_ServerBrowser:join(entry)
	local problem = MP_ServerBrowser.getProblem(entry.info);
	if problem ~= nil then
		self.screen:showPopup(SSB_DialogueBox):init(MP_Texts.get("$MP_Browser_NotPossible") .. "\n\n" .. problem, { "$SSB_UI_OK" }, {});
		return;
	end;
	MP_ServerBrowser.useCareerName();
	if MP_Session:joinFound(entry.connection) then
		MP_Gate.activate("joining from the main menu");
	end;
end;
