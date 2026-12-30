--
--
-- SubwaySim 2 Multiplayer
-- Module MP_TrackPlan.lua
--
-- The other players in the game's track plan (Patches/TrackPlan): a train symbol with the name of
-- who drives it and who rides along, a person with the name for those on foot.
--
-- Everybody shows on the whole map: the server tells where all trains are and, every 2 s, where
-- all players are (PLAYER_PLACES). Within 500 m the game hears of them up to 10 times a second
-- anyway, for their figures (MP_Avatars), and the track plan goes by that.
--
--
-- Author:	TheFlash
-- Date:	30/12/2026
-- Updated: divadsn - 30/12/2026 (all players on the whole map)
--
--

MP_TrackPlan = MP_TrackPlan or {};

MP_TrackPlan.TRAIN_ICON		= "/SubwaySim2_Core/UI/Icons/IconTrain.IconTrain";
MP_TrackPlan.PLAYER_ICON	= "/SubwaySim2_Core/UI/Icons/Player.Player";
MP_TrackPlan.ICON_SIZE		= 8;		-- m, as the game's symbol of the own player
MP_TrackPlan.MIN_ICON_SIZE	= 24;		-- px: zoomed out it gets no smaller, to be found on the whole map
MP_TrackPlan.MAX_SCALE		= 16;		-- px per m: zoomed in further it gets no larger (SSB_TrackPlanWidget)
MP_TrackPlan.FONT_SIZE		= 12;		-- as the station names
MP_TrackPlan.TEXT_GAP		= 4;		-- px between symbol and name

MP_TrackPlan.TIMEOUT		= 6.0;		-- s without PLAYER_PLACES: who isn't driving is gone

local STATE_FOOT = 1;		-- MP_Avatars

--- The other players with a known place, one marker per train or person on foot.
---@return table[] markers { x, y, icon, names }
function MP_TrackPlan.collect()
	local server = MP_Session.server;
	if server == nil or MP_Session.state ~= "connected" then
		return {};
	end;

	local markers, byTrain = {}, {};
	local function trainMarker(train)
		local marker = byTrain[train.id];
		if marker == nil and train.segment ~= nil and train.segment ~= 0 then
			local location = RailwaySystem.getLocation(train.segment, train.distance);
			if location ~= nil then
				marker = { x = location.x, y = location.y, icon = MP_TrackPlan.TRAIN_ICON, names = {} };
				byTrain[train.id] = marker;
				table.insert(markers, marker);
			end;
		end;
		return marker;
	end;

	-- drivers first: their names come before the passengers'
	local isDriving = {};
	for _, train in pairs(MP_World.trains or {}) do
		if train.driverId ~= nil and train.driverId ~= server.playerId then
			local marker = trainMarker(train);
			if marker ~= nil then
				isDriving[train.driverId] = true;
				table.insert(marker.names, MP_Session:getPlayerNameById(train.driverId));
			end;
		end;
	end;

	local now = MP_Net.now();
	local places = {};
	if MP_World.placesAt ~= nil and now - MP_World.placesAt <= MP_TrackPlan.TIMEOUT then
		for _, place in ipairs(MP_World.places) do
			places[place.id] = place;
		end;
	end;
	for _, player in ipairs(MP_Session.players or {}) do
		local place = nil;
		if player.id ~= server.playerId and not isDriving[player.id] then
			local remote = MP_Avatars.remotes[player.id];
			local sample = remote ~= nil and now - (remote.lastRecv or 0) <= MP_Avatars.TIMEOUT and remote.samples[#remote.samples] or nil;
			if sample == nil then		-- further away
				place = places[player.id];
			elseif sample.state >= STATE_FOOT then
				place = { state = sample.state, trainId = sample.trainId, x = sample.world.x, y = sample.world.y };
			end;
		end;
		if place ~= nil then
			local train = place.state > STATE_FOOT and MP_World.trains[place.trainId] or nil;
			local marker = train ~= nil and trainMarker(train) or nil;
			if marker ~= nil then
				table.insert(marker.names, player.name);
			else		-- on foot, or in a train the game doesn't know
				table.insert(markers, { x = place.x, y = place.y, icon = MP_TrackPlan.PLAYER_ICON, names = { player.name } });
			end;
		end;
	end;
	return markers;
end;

--- Draws the markers. Only from the widget's onPaint, after the game's own drawing (it has set
--- the painter up).
---@param widget SSB_TrackPlanWidget
function MP_TrackPlan.paint(widget)
	if not widget.isInitialized then
		return;
	end;
	local pixelPerMeter	= widget.widgetSize.y / (widget.worldMax.y - widget.worldMin.y);
	local pixels		= math.max(MP_TrackPlan.ICON_SIZE * math.min(pixelPerMeter, MP_TrackPlan.MAX_SCALE), MP_TrackPlan.MIN_ICON_SIZE);
	local worldSize		= Vector2:new(pixels / pixelPerMeter, pixels / pixelPerMeter);
	local margin		= worldSize.x;

	for _, marker in ipairs(MP_TrackPlan.collect()) do
		if marker.x >= widget.worldMin.x - margin and marker.x <= widget.worldMax.x + margin
			and marker.y >= widget.worldMin.y - margin and marker.y <= widget.worldMax.y + margin then
			local position = Vector2:new(marker.x, marker.y);
			TrackPlanWidgetPainter.setCurrentImage(marker.icon);
			TrackPlanWidgetPainter.drawImage(position, worldSize, 0);
			local screen = TrackPlanWidgetPainter.getScreenPosition(position);
			Widget.drawText(table.concat(marker.names, ", "), Vector2:new(screen.x + pixels / 2 + MP_TrackPlan.TEXT_GAP, screen.y),
				MP_TrackPlan.FONT_SIZE, FlowWidget.FG_COLOR_YELLOW, Vector2:new(0, 0.5), 0, TrackPlanWidgetPainter.getLayerId());
		end;
	end;
end;
