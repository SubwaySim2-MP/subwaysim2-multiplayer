--
--
-- SubwaySim 2 Multiplayer
-- Module Patches/MainMenu.lua
--
-- The main menu's "Multiplayer" tile. The city selection's wide tile gives up its right half, so
-- the new one stands above "Tutorials" in the menu's grid. It is there also while the mod is
-- inactive (MP_Gate).
--
-- Patched game code, to be checked after a game update:
--   SSB_MainMenu: new
--   WBP_SSB_MainMenu (blueprint): CanvasPanel_22 (1920 x 1080), ImageButton_City at -250, -230
--     from its center, 640 x 368
--
--
-- Author:	TheFlash
-- Date:	30/12/2026
--
--

if MP_ServerBrowser ~= nil then

local CANVAS		= "CanvasPanel_22";
local TILE_SIZE		= { 310, 368 };		-- as wide as "Quick Play" and "Tutorials" below, as high as the city selection
local TILE_POSITION	= { 1040, 310 };	-- from the canvas' top left corner: a new slot is anchored there
local TILE_IMAGE	= "/SubwaySim2_Core/UI/MainMenu/Backgrounds/Sandbox.Sandbox";

function MP_ServerBrowser.addMenuTile(menu)
	local canvasId	= Widget.getChild(menu.id, CANVAS);
	local cityId	= Widget.getChild(menu.id, "ImageButton_City");
	if canvasId == nil or canvasId == 0 or cityId == nil or cityId == 0 then
		printf("[MP] The main menu has changed: no multiplayer tile.");
		return;
	end;

	MP_Texts.install();
	Widget.setDesiredSize(cityId, Vector2:new(TILE_SIZE[1], TILE_SIZE[2]));
	local tile = FlowWidget.create(SSB_ImageButton, canvasId)
		:setImage(TILE_IMAGE, false)
		:setText("$MP_MainMenu_Tile", "", EVerticalAlignment.Bottom, ETextJustify.Left)
		:setGradient(true, true, false, 0.5)
		:registerActions({
			FlowWidget.toSelectAction(function()
				MP_ServerBrowser:open();
			end),
		})
		:registerFlow(menu.id);
	Widget.setDesiredPosition(tile.id, Vector2:new(TILE_POSITION[1], TILE_POSITION[2]));
	Widget.setDesiredSize(tile.id, Vector2:new(TILE_SIZE[1], TILE_SIZE[2]));
end;

function MP_ServerBrowser.installMainMenu()
	local Menu = SSB_MainMenu;
	if Menu == nil or Menu.mpInstalled then
		return;
	end;
	Menu.mpInstalled = true;
	local new = Menu.new;
	Menu.new = function(...)
		local menu = new(...);
		MP_ServerBrowser.addMenuTile(menu);
		return menu;
	end;
end;

MP_ServerBrowser.installMainMenu();

end;
