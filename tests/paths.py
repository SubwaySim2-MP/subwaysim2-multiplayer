"""Where the tests find this repo's parts and the two mods.

The mods are in mods/. To test another copy, point these at its plugin folder:

  MP_MOD_DIR     the multiplayer mod (SWS2_Multiplayer), also for mp-proto's protocol test
  MP_DATA_DIR    the map files (data/)
  MP_EXPORT_DIR  the server export mod (SWS2_MultiplayerServerExport)
"""
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DATA_DIR = os.environ.get("MP_DATA_DIR") or os.path.join(ROOT, "data")
MOD_DIR = os.environ.get("MP_MOD_DIR") or os.path.join(ROOT, "mods", "SWS2_Multiplayer")
EXPORT_DIR = os.environ.get("MP_EXPORT_DIR") or os.path.join(ROOT, "mods", "SWS2_MultiplayerServerExport")
LUA_DIR = os.path.join(MOD_DIR, "Lua")
EXPORT_LUA = os.path.join(EXPORT_DIR, "Lua")

if not os.path.exists(os.path.join(LUA_DIR, "mod.lua")):
    sys.exit(f"no Lua/mod.lua in '{MOD_DIR}' (MP_MOD_DIR: the SWS2_Multiplayer plugin folder)")

# the wire codec lives with the mod (its own tests use it too)
sys.path.insert(0, os.path.join(MOD_DIR, "tests"))


def need_export_mod():
    """For the tests that run the server export mod's scripts."""
    if not os.path.exists(os.path.join(EXPORT_LUA, "MPX_Main.lua")):
        sys.exit(f"no Lua/MPX_Main.lua in '{EXPORT_DIR}' (MP_EXPORT_DIR: the SWS2_MultiplayerServerExport plugin folder)")
