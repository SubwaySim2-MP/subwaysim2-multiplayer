# SubwaySim 2 Multiplayer: the game mod

`SWS2_Multiplayer` turns SubwaySim 2 into a client of a dedicated multiplayer server. The
server runs the world (clock, weather, AI traffic, signals); players join, take over
server trains and see each other: as characters walking around, riding along in trains
and sitting in cabs, and their trains' doors, lights and cabs.

The server, the relay and the launcher are in the same repository, see its
[README](../../README.md).

## Players

Install the launcher and the mod's pak from the releases, pick a server and press Play.
The launcher checks the mod and starts the game, which joins by itself. Unless the launcher
started the game, the mod only adds the **Multiplayer** tile to the main menu: no network, no
keys, no other changes to the game (`Lua/MP_Gate.lua`). Single-player is untouched, also with
the mod installed.

The **Multiplayer** tile lists the servers on this PC and in the local network that have no
password, with their map and players; pick one to join it. The others see your career profile's
name. Servers on the internet and ones with a password aren't in the list: the game can only
reach them through the launcher (Play in the launcher also works while the game is running).

In the game you start on foot at a station, in Hamburg at Barmbek. To take over a train, sit down in its cab
while it stands at a platform with open doors and confirm, as in the sandbox. You drive it
from then on, also its next services, as long as it has one. At the end of each service the
game's summary of your drive appears, and you choose whether to continue with the train's
next service or give it back. Where the train turns in a siding, the tasks lead you into
it first: the summary comes there, before you change ends. With the game's setting **Uninterrupted Timetable
Transitions** you go on without being asked. The sandbox's **Hand Over
Service** lets the game's AI drive it for you, until you take control again: **Take
Control** in the sandbox menu, or sit down in its cab (while the train stands). **Release
Train** gives it back to the server. Pass a red signal and the screen goes dark for a
moment: your train is back in front of it. Servers count passed red signals, speeding and driving
in reverse from the rear cab, and remove who does it again and again. In the pause menu, **Leave Server** closes the game
(back to the main menu if you joined from its server list) and **Reconnect** joins the same server again.
If the session ends without you (the server closes, the connection is lost, you are kicked), a dialog
says why and offers both; after a ban or with another version of the map only Leave Server.

You can join without the DLCs the server's trains are from. You then see the game's own stand-ins for those
trains: they run where everybody else sees them, but you can't board or drive them. Trips on the U4 can only
be driven with its DLC. All other trains are yours to take over; in a cab you can't use, the game says which
DLC is missing.

Other players appear as their career driver character (the one picked in the game's
career profile) with their name above them, within 500 m of you. In a train they ride
along in their car; in a cab they are the driver you see through the window.

The track plan shows the other players too: a train with the names of its driver and passengers,
a person with the name for those on foot. Everybody shows on the whole map.

To ride along as a passenger, look at a free seat in a train and click on it, as on the
driver's seat. **F** (gamepad: D-pad down) gets up again; it also sits down on the seat in
front of you. The key is in the game's settings as **Sit Down / Stand Up**, once you are on a
server. The others see you sitting there, and no
AI passenger takes your seat.

Everybody sees which doors, windows and folding seats you open or close as a passenger, also
in a train another player drives. Locked doors stay locked, and the cab belongs to its driver.

Too much honking? **Other Players' Horns** in the game's settings (System, Multiplayer) turns
the horns of trains other players drive off, for you alone. Like the key above, it is there once you are
on a server.

On New Year's Eve, from 18:00 to 02:00 on the server's clock, rockets go up beside outdoor
track. **New Year's Eve Fireworks** in the same place turns them off, for you alone.

Texts are the game's own where it has them, in every language of the game; the
mod's few own texts are in English and German.

## This folder

| Path | What |
|---|---|
| `Lua/` | the mod's scripts; `MP_Protocol.lua` and `MP_Config.lua` define the network protocol |
| `Content/UI/WBP_MP_NameTag` | the name tag above other players (widget for `MP_NameTag` in `Lua/MP_Avatars.lua`) |
| `SWS2_Multiplayer.uplugin` | the Unreal plugin the release pak is built from |
| `tests/` | Lua tests in Python with [lupa](https://pypi.org/project/lupa/) (LuaJIT): `pip install lupa`, then `python tests/test_<name>.py`. `test_signals.py` has an extra part that needs the game's Lua scripts (`MP_GAME_LUA`), skipped without |

The release pak is built in the SubwaySim 2 modding kit and attached to the GitHub release.

**Protocol changes:** bump `PROTOCOL_VERSION` in `Lua/MP_Config.lua`, and
change `mp-proto` in the same commit. `cargo test` compares the two.

**Versions:** raise the mod's version for a breaking change (or anything a server should be able
to insist on), and once for every release to players, also when it only fixes bugs. Not for single
commits, bugfixes or test paks in between. It is in `Lua/mod.lua`, `Lua/MP_Config.lua`
(`MOD_VERSION`) and `SWS2_Multiplayer.uplugin` (`cargo test` checks that they agree). The
game sends it when it joins, and the server turns down mods that are too old.

**Testing in the game without a pak:** copy the `Lua` folder's files to
`Documents\My Games\SubwaySim 2\Mods\SWS2_Multiplayer\`. Loose files shadow the pak file by
file until they are deleted. Loose Lua has no widgets: without a pak that contains
`Content/UI/WBP_MP_NameTag` there are no name tags (the avatars themselves work).

**Developer mode:** without the launcher the mod stays inactive. To test without it,
create `Documents\My Games\SubwaySim 2\MP_Dev.lua` containing
`return { debugKeys = true };`. The mod is then always active, with the debug keys
(main menu): Ctrl+Shift+J join, L leave, N status, T test chat, G go to a server train.
Delete the file to get the player's behaviour back.

## License

Copyright (C) 2026 the SubwaySim2-MP contributors.

Licensed under the [GNU General Public License v3.0](LICENSE) or later. You may use, change and share it; if you distribute a changed version, you must publish its source under the same license. SubwaySim 2 and its content belong to their owners and are not covered by this license.
