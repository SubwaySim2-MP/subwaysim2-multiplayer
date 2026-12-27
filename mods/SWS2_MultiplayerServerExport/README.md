# SubwaySim 2 Multiplayer: server export mod

`SWS2_MultiplayerServerExport` writes the data a multiplayer server needs for a map, so the
server host needs no game files. Players don't need this mod.

1. Install the mod (release pak) next to the maps, DLCs and repaint mods the server shall run.
2. Start a **Sandbox** game on the map and wait until it has loaded.
3. Press **Ctrl+Shift+E**. The game writes to `Documents/My Games/SubwaySim 2/`:
   - `MP_Map_<map>.lua`: the track network (segments, signals, stations, stop points)
   - `MP_Data_<map>.lua`: stations, timetables, day plans, train compositions with
     their car numbers, interlockings

   Both hold JSON despite the extension.
4. Copy both files into the server's data folder.

Redo the export after a game, DLC or mod update. The server is documented in
the repository's [README](../../README.md); `tests/test_mapexport.py` there runs this mod's
scripts.

## Recording a singleplayer game

To check that the server's AI traffic is that of the game, the mod records what the AI trains
of a Sandbox game do; `mp-compare` (see the repository's README) compares it with the server.

1. Start a new **Sandbox** game (no savegame) and press **Ctrl+Shift+R** as soon as it has
   loaded.
2. Just watch: don't drive, don't stand in a train's way, don't change the time or its speed.
   Half an hour shows most of it; the busiest hours show the most.
3. **Ctrl+Shift+R** again ends the recording.

It writes `MP_Record_<map>_<date>_<time>_<part>.lua` to `Documents/My Games/SubwaySim 2/`, a
new part every five minutes of the game's time. Trains far from the camera run without
bodies; the game simplifies them, so `mp-compare` lists their driving times separately. A
ride along as a passenger, or a walk along the platforms, gives more of the full ones. Mods
that change the AI traffic show up as differences: best record without them.

## License

Copyright (C) 2026 the SubwaySim2-MP contributors.

Licensed under the [GNU General Public License v3.0](LICENSE) or later. You may use, change and share it; if you distribute a changed version, you must publish its source under the same license. SubwaySim 2 and its content belong to their owners and are not covered by this license.
