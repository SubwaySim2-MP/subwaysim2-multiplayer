//! Dedicated server of SWS2_Multiplayer.
//!
//! - `mapdata`, `gamedata`, `maps`: the track network (map export) and the game's
//!   stations, timetables and interlockings (SWS2_MultiplayerServerExport mod).
//! - `settings`: which settings of a map the server knows.
//! - `config`: the config file (name, password, max players, repaints).
//! - `world`: clock and AI traffic.
//! - `avatars`: where the players are, passed on to the players near them.
//! - `moderation`: bans, limits per connection, players who keep blocking the line.
//! - `server`: players over UDP (the game, on the LAN) and WebSocket (through `mp-relay`).
//! - `recording`, `compare`: a recorded singleplayer game against the server's traffic.
//! - `web`: the live map, a web page on the WebSocket port.

pub mod avatars;
pub mod compare;
pub mod config;
pub mod dates;
pub mod gamedata;
pub mod json;
pub mod mapcheck;
pub mod mods;
pub mod mapdata;
pub mod maps;
pub mod moderation;
pub mod proxy;
pub mod recording;
pub mod server;
pub mod settings;
pub mod web;
pub mod world;
