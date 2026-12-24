//! Wire format and messages of the SWS2_Multiplayer protocol, shared by the
//! dedicated server (`mp-server`) and the relay on the player's PC (`mp-relay`).

pub mod auth;
pub mod modfiles;
pub mod protocol;
pub mod version;
pub mod wire;

pub use protocol::{decode, encode, msg, name, schema, seq_diff, Data, Val, HEADER, LOADING_TIMEOUT, PROTOCOL_VERSION};
pub use wire::{frame, unframe, WireError};
