//! Messages of the multiplayer protocol. Must match `Lua/MP_Protocol.lua` (a test below
//! reads the Lua file and compares the schemas).
//!
//! Packet body: u8 HEADER, u8 message type, fields of the schema.
//! Reliable:    u8 HEADER, u8 RELIABLE, u16 sequence, u8 inner type, fields of the inner schema.
//! Field kinds: u8 u16 u32 i32 str, fix (i32 in 1/1000: the game's Network has no floats),
//! list (u8 count + sub-schema per item).

use std::collections::HashMap;

use crate::wire::{frame, Reader, WireError, Writer};

pub const PROTOCOL_VERSION: u16 = 32;
pub const HEADER: u8 = 180;
/// Seconds a game that loads the map may stay silent: the server keeps the player, the relay
/// its connection.
pub const LOADING_TIMEOUT: f64 = 120.0;

#[allow(dead_code)]
pub mod msg {
    pub const DISCOVER: u8 = 1;
    pub const SERVER_INFO: u8 = 2;
    pub const JOIN_REQUEST: u8 = 3;
    pub const JOIN_ACCEPT: u8 = 4;
    pub const JOIN_REJECT: u8 = 5;
    pub const PING: u8 = 6;
    pub const PONG: u8 = 7;
    pub const LEAVE: u8 = 8;
    pub const RELIABLE: u8 = 9;
    pub const ACK: u8 = 10;
    pub const PLAYER_LIST: u8 = 20;
    pub const CHAT: u8 = 21;
    pub const PLAYER_STATE: u8 = 22;
    pub const PLAYER_KEY: u8 = 23;
    pub const TRAIN_SPAWN: u8 = 31;
    pub const TRAIN_REMOVE: u8 = 32;
    pub const TRAIN_STOP: u8 = 33;
    pub const TRAIN_DEPART: u8 = 34;
    pub const ROUTE_SET: u8 = 35;
    pub const ROUTE_CANCEL: u8 = 36;
    pub const TRAIN_VEHICLE: u8 = 37;
    pub const TRAIN_PLATFORM: u8 = 38;
    pub const TRAIN_DELAY: u8 = 39;
    pub const WORLD_CLOCK: u8 = 40;
    pub const TRAIN_STATES: u8 = 41;
    pub const TRAIN_DOORS: u8 = 42;
    pub const AVATARS: u8 = 43;
    pub const TRAIN_MOTION: u8 = 44;
    pub const TRAIN_USE: u8 = 45;
    pub const RUNS_CANCELLED: u8 = 46;
    pub const PLAYER_PLACES: u8 = 47;
    pub const NIGHT_TRIPS: u8 = 48;
    pub const TRAIN_COUPLING: u8 = 49;
    pub const TAKEOVER_REQUEST: u8 = 50;
    pub const TAKEOVER_REPLY: u8 = 51;
    pub const HANDBACK: u8 = 52;
    pub const TRAIN_CONTROL: u8 = 53;
    pub const PLAYER_TRAIN: u8 = 54;
    pub const PLAYER_DOORS: u8 = 55;
    pub const PLAYER_VEHICLE: u8 = 56;
    pub const INTEREST: u8 = 57;
    pub const PLAYER_AVATAR: u8 = 58;
    pub const PLAYER_LOOK: u8 = 59;
    pub const MAP_CHECK: u8 = 60;
    pub const PLAYER_IDLE: u8 = 61;
    pub const PLAYER_USE: u8 = 62;
    pub const PLAYER_COUPLING: u8 = 63;
}

pub const NAMES: &[(u8, &str)] = &[
    (msg::DISCOVER, "DISCOVER"),
    (msg::SERVER_INFO, "SERVER_INFO"),
    (msg::JOIN_REQUEST, "JOIN_REQUEST"),
    (msg::JOIN_ACCEPT, "JOIN_ACCEPT"),
    (msg::JOIN_REJECT, "JOIN_REJECT"),
    (msg::PING, "PING"),
    (msg::PONG, "PONG"),
    (msg::LEAVE, "LEAVE"),
    (msg::RELIABLE, "RELIABLE"),
    (msg::ACK, "ACK"),
    (msg::PLAYER_LIST, "PLAYER_LIST"),
    (msg::CHAT, "CHAT"),
    (msg::PLAYER_STATE, "PLAYER_STATE"),
    (msg::TRAIN_SPAWN, "TRAIN_SPAWN"),
    (msg::TRAIN_REMOVE, "TRAIN_REMOVE"),
    (msg::TRAIN_STOP, "TRAIN_STOP"),
    (msg::TRAIN_DEPART, "TRAIN_DEPART"),
    (msg::ROUTE_SET, "ROUTE_SET"),
    (msg::ROUTE_CANCEL, "ROUTE_CANCEL"),
    (msg::TRAIN_VEHICLE, "TRAIN_VEHICLE"),
    (msg::TRAIN_PLATFORM, "TRAIN_PLATFORM"),
    (msg::TRAIN_DELAY, "TRAIN_DELAY"),
    (msg::WORLD_CLOCK, "WORLD_CLOCK"),
    (msg::TRAIN_STATES, "TRAIN_STATES"),
    (msg::TRAIN_DOORS, "TRAIN_DOORS"),
    (msg::AVATARS, "AVATARS"),
    (msg::TRAIN_MOTION, "TRAIN_MOTION"),
    (msg::TRAIN_USE, "TRAIN_USE"),
    (msg::RUNS_CANCELLED, "RUNS_CANCELLED"),
    (msg::PLAYER_PLACES, "PLAYER_PLACES"),
    (msg::NIGHT_TRIPS, "NIGHT_TRIPS"),
    (msg::TAKEOVER_REQUEST, "TAKEOVER_REQUEST"),
    (msg::TAKEOVER_REPLY, "TAKEOVER_REPLY"),
    (msg::HANDBACK, "HANDBACK"),
    (msg::TRAIN_CONTROL, "TRAIN_CONTROL"),
    (msg::PLAYER_TRAIN, "PLAYER_TRAIN"),
    (msg::PLAYER_DOORS, "PLAYER_DOORS"),
    (msg::PLAYER_VEHICLE, "PLAYER_VEHICLE"),
    (msg::INTEREST, "INTEREST"),
    (msg::PLAYER_AVATAR, "PLAYER_AVATAR"),
    (msg::PLAYER_LOOK, "PLAYER_LOOK"),
    (msg::MAP_CHECK, "MAP_CHECK"),
    (msg::PLAYER_IDLE, "PLAYER_IDLE"),
    (msg::PLAYER_USE, "PLAYER_USE"),
    (msg::PLAYER_KEY, "PLAYER_KEY"),
    (msg::TRAIN_COUPLING, "TRAIN_COUPLING"),
    (msg::PLAYER_COUPLING, "PLAYER_COUPLING"),
];

pub fn name(t: u8) -> String {
    NAMES.iter().find(|(id, _)| *id == t).map(|(_, n)| n.to_string()).unwrap_or_else(|| t.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    U8,
    U16,
    U32,
    I32,
    Str,
    /// i32 in 1/1000
    Fix,
    List(&'static [Field]),
}

pub type Field = (&'static str, Kind);

use Kind::*;

const PLAYER: &[Field] = &[("id", U16), ("name", Str), ("rtt", U16)];
/// v17 rearLeads: 1 when the end with the last car (as the game lists them) is in front.
/// v20 accel, age: how long before the message's serverTime (ms) the train was there
const STATE: &[Field] = &[
    ("id", U16),
    ("segment", U16),
    ("distance", Fix),
    ("speed", Fix),
    ("rearLeads", U8),
    ("accel", Fix),
    ("age", U16),
];
/// v20: where a player's train is at `time` (the server's clock, ms: MP_Session:serverNow)
const MOTION: &[Field] = &[("trainId", U16), ("time", U32), ("segment", U16), ("distance", Fix), ("speed", Fix), ("accel", Fix)];
/// A car of PLAYER_DOORS / TRAIN_DOORS: unlocked sides (bit 0 left, bit 1 right) and a bit
/// per door of each side, front to back
const DOOR_CAR: &[Field] = &[("unlocked", U8), ("left", U16), ("right", U16)];
/// v11: doors of a player's train, counted from the end at segment/distance
const DOORS: &[Field] = &[("trainId", U16), ("seq", U16), ("segment", U16), ("distance", Fix), ("cars", List(DOOR_CAR))];
/// An entry of PLAYER_VEHICLE / TRAIN_VEHICLE: a car (as in DOORS), what (see the client's
/// MP_Vehicle.lua) and its value
pub const VEHICLE_ENTRY: &[Field] = &[("car", U8), ("key", Str), ("num", Fix), ("text", Str)];
/// v12: lights, cabs and announcements of a player's train; level 1 outside, 2 cabs, 3 events
const VEHICLE: &[Field] = &[("trainId", U16), ("level", U8), ("entries", List(VEHICLE_ENTRY))];
/// v12: per train another player drives, how much of it a player sees (1 outside, 2 cabs)
const INTEREST_TRAIN: &[Field] = &[("id", U16), ("level", U8)];
/// v25: something of a train that anybody may use, and how it should be then (the client's
/// MP_Use.lua). car as in DOORS (nobody drives: as the game lists them); kind 1 a passenger door:
/// side (1 left, 2 right) and index as in DOORS, state 1 open, 0 closed; kind 2 a window or end door:
/// index and state as entry d<index> of VEHICLE; kind 3 a folding seat: as a<index>;
/// kind 4 a cab's door: as 2, only while nobody drives
const USE: &[Field] = &[("trainId", U16), ("car", U8), ("kind", U8), ("side", U8), ("index", U8), ("state", U8)];
/// v13: a player's avatar (the client's MP_Avatars.lua). state 0 none, 1 on foot, 2 in a
/// train, 3 in a cab, 4 on a seat of a train (v24); world position and yaw always (the
/// server's distance check); from 2 on also the train, the car (counted from the end at
/// segment/distance) and the place in the car
pub const AVATAR: &[Field] = &[
    ("seq", U16),
    ("state", U8),
    ("x", Fix),
    ("y", Fix),
    ("z", Fix),
    ("yaw", Fix),
    ("speed", Fix),
    ("trainId", U16),
    ("car", U8),
    ("segment", U16),
    ("distance", Fix),
    ("lx", Fix),
    ("ly", Fix),
    ("lz", Fix),
    ("lyaw", Fix),
];
/// v29: where a player is, for the track plan (PLAYER_PLACES): state as in AVATAR
const PLACE: &[Field] = &[("id", U16), ("state", U8), ("x", Fix), ("y", Fix), ("trainId", U16)];
/// An avatar of AVATARS: whose, then the fields of AVATAR
const AVATAR_ITEM: &[Field] = &[
    ("id", U16),
    ("seq", U16),
    ("state", U8),
    ("x", Fix),
    ("y", Fix),
    ("z", Fix),
    ("yaw", Fix),
    ("speed", Fix),
    ("trainId", U16),
    ("car", U8),
    ("segment", U16),
    ("distance", Fix),
    ("lx", Fix),
    ("ly", Fix),
    ("lz", Fix),
    ("lyaw", Fix),
];

/// v26: from this stop of a trip on the train departs this many seconds late
const LATE: &[Field] = &[("tripKey", Str), ("tripDay", U32), ("stopIndex", U8), ("late", U16), ("growing", U8)];

/// v28: no train runs this trip from this stop on
const RUN: &[Field] = &[("tripKey", Str), ("tripDay", U32), ("stopIndex", U8)];
const TRIP: &[Field] = &[("tripKey", Str)];

/// The schema of a message type, None for unknown types (and the RELIABLE wrapper).
pub fn schema(t: u8) -> Option<&'static [Field]> {
    Some(match t {
        msg::DISCOVER => &[("nonce", U32), ("version", U16)],
        msg::SERVER_INFO => &[
            ("nonce", U32),
            ("version", U16),
            ("serverName", Str),
            ("mapName", Str),
            ("players", U8),
            ("maxPlayers", U8),
        ],
        // v30: the key the player's mod saves, once after joining
        msg::PLAYER_KEY => &[("key", Str)],
        msg::JOIN_REQUEST => &[
            ("nonce", U32),
            ("version", U16),
            ("playerName", Str),
            ("mapName", Str),
            ("modVersion", Str),
            // v18: fingerprint of the timetables of the player's map (mp-server: mapcheck.rs)
            ("mapCheck", Str),
        ],
        msg::JOIN_ACCEPT => &[
            ("nonce", U32),
            ("playerId", U16),
            ("serverName", Str),
            ("mapName", Str),
            ("worldTime", U32),
        ],
        // final: 1 if joining again doesn't help (a ban, another map)
        msg::JOIN_REJECT => &[("nonce", U32), ("reason", Str), ("final", U8)],
        msg::PING => &[("seq", U16), ("clientTime", U32), ("rtt", U16)],
        msg::PONG => &[("seq", U16), ("clientTime", U32), ("serverTime", U32)],
        msg::LEAVE => &[],
        msg::ACK => &[("seq", U16)],
        msg::PLAYER_LIST => &[("players", List(PLAYER))],
        msg::CHAT => &[("fromId", U16), ("text", Str)],
        // 0 playing, 1 loading the map (long timeout), 2 somebody is at the controls
        msg::PLAYER_STATE => &[("state", U8)],
        msg::TRAIN_SPAWN => &[
            ("trainId", U16),
            ("line", Str),
            ("service", Str),
            ("composition", Str),
            ("length", Fix),
            ("hidden", U8),
            ("load", U8),
            ("tripKey", Str),
            ("tripDay", U32),
            ("stopIndex", U8),
            // v10: the composition the timetable asked for, when `composition` is a repaint
            // the server picked (the client falls back to it without the repaint mod)
            ("baseComposition", Str),
            // v15: what the game would draw by chance: car types and numbers ("unit=538",
            // one per line), and the course number (0 unknown)
            ("cars", Str),
            ("course", U16),
            // v32: 1: a unit that stands in a siding, dark and without a trip
            ("unit", U8),
        ],
        msg::TRAIN_STOP => &[
            ("trainId", U16),
            ("doors", U8),
            ("load", U8),
            ("tripKey", Str),
            ("tripDay", U32),
            ("stopIndex", U8),
        ],
        msg::TRAIN_DEPART => &[("trainId", U16), ("load", U8)],
        // speed: timetable speed limit of the stop the route leads to (km/h, 0 none; v9)
        // onSight: 1 if that stop asks for on sight (v22), + 2 if a train may be on the track (v23)
        // shownAspect, shownSpeed: what the signal should show ("", 0: not known; 999: no limit; v23)
        msg::ROUTE_SET => &[
            ("trainId", U16),
            ("signal", Str),
            ("route", U8),
            ("target", Str),
            ("speed", U16),
            ("aspectRoute", Str),
            ("onSight", U8),
            ("shownAspect", Str),
            ("shownSpeed", U16),
        ],
        msg::ROUTE_CANCEL => &[("trainId", U16), ("signal", Str)],
        msg::TRAIN_PLATFORM => &[("trainId", U16), ("tripKey", Str), ("tripDay", U32), ("stopIndex", U8), ("platform", Str)],
        msg::TRAIN_DELAY => &[("trainId", U16), ("delays", List(LATE))],
        msg::RUNS_CANCELLED => &[("runs", List(RUN))],
        // Saturday's trips the day runs at night too (mp-server: gamedata/night.rs)
        msg::NIGHT_TRIPS => &[("tripDay", U32), ("trips", List(TRIP))],
        msg::TAKEOVER_REQUEST => &[("trainId", U16)],
        msg::TAKEOVER_REPLY => &[("trainId", U16), ("ok", U8), ("reason", Str)],
        msg::HANDBACK => &[("trainId", U16)],
        // playerId 0: the AI drives
        msg::TRAIN_CONTROL => &[("trainId", U16), ("playerId", U16)],
        msg::PLAYER_TRAIN => &[
            ("trainId", U16),
            ("segment", U16),
            ("distance", Fix),
            ("speed", Fix),
            ("doors", U8),
            // v20: when it was there (the server's clock, ms) and how it accelerates
            ("time", U32),
            ("accel", Fix),
        ],
        // v20: a PLAYER_TRAIN passed on at once to who is near the train
        msg::TRAIN_MOTION => MOTION,
        msg::PLAYER_DOORS | msg::TRAIN_DOORS => DOORS,
        msg::PLAYER_VEHICLE | msg::TRAIN_VEHICLE => VEHICLE,
        // v25: asked of the server; passed on to the train's driver, or to everyone when nobody drives
        msg::PLAYER_USE | msg::TRAIN_USE => USE,
        // v31, to a train's driver: what to do at a stop ahead. change 0 nothing, 1 couple the unit,
        // 2 leave one. v32: the unit is a train, 0: none stands there (yet)
        msg::TRAIN_COUPLING => &[
            ("trainId", U16),
            ("change", U8),
            ("tripKey", Str),
            ("tripDay", U32),
            ("stopIndex", U8),
            ("unitId", U16),
        ],
        // its driver's game has done it; the train's new TRAIN_SPAWN says that it counts
        msg::PLAYER_COUPLING => &[("trainId", U16), ("change", U8)],
        msg::INTEREST => &[("trains", List(INTEREST_TRAIN))],
        msg::PLAYER_AVATAR => AVATAR,
        msg::AVATARS => &[("avatars", List(AVATAR_ITEM))],
        msg::PLAYER_PLACES => &[("players", List(PLACE))],
        // the client sends playerId 0, the server passes it on with the sender's id
        msg::PLAYER_LOOK => &[("playerId", U16), ("character", Str)],
        // v18: the loaded map's track (mp-server: mapcheck.rs)
        msg::MAP_CHECK => &[("segments", Str), ("length", Fix), ("signals", Str)],
        // v19: the driver could go on but stands; seconds until the AI drives, 0: now
        msg::PLAYER_IDLE => &[("trainId", U16), ("seconds", U16)],
        msg::TRAIN_REMOVE => &[("trainId", U16), ("reason", U8)],
        msg::WORLD_CLOCK => &[("day", U32), ("minute", Fix), ("timescale", Fix), ("weather", U8), ("serverTime", U32)],
        msg::TRAIN_STATES => &[("serverTime", U32), ("trains", List(STATE))],
        _ => return None,
    })
}

/// A field value. Integers and numbers convert into each other when written.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Int(i64),
    Num(f64),
    Str(String),
    List(Vec<Data>),
}

macro_rules! from_int {
    ($($t:ty),*) => { $(impl From<$t> for Val { fn from(v: $t) -> Self { Val::Int(v as i64) } })* };
}
from_int!(u8, u16, u32, u64, i32, i64, usize);

impl From<f64> for Val {
    fn from(v: f64) -> Self {
        Val::Num(v)
    }
}
impl From<&str> for Val {
    fn from(v: &str) -> Self {
        Val::Str(v.to_string())
    }
}
impl From<String> for Val {
    fn from(v: String) -> Self {
        Val::Str(v)
    }
}
impl From<&String> for Val {
    fn from(v: &String) -> Self {
        Val::Str(v.clone())
    }
}
impl From<Vec<Data>> for Val {
    fn from(v: Vec<Data>) -> Self {
        Val::List(v)
    }
}

/// The fields of a message by name (missing fields are written as 0 / "").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Data {
    map: HashMap<String, Val>,
}

impl Data {
    pub fn new() -> Self {
        Self::default()
    }
    /// Builder: `Data::new().with("seq", 3).with("text", "hi")`.
    pub fn with(mut self, key: &str, v: impl Into<Val>) -> Self {
        self.map.insert(key.to_string(), v.into());
        self
    }
    pub fn set(&mut self, key: &str, v: impl Into<Val>) {
        self.map.insert(key.to_string(), v.into());
    }
    pub fn get(&self, key: &str) -> Option<&Val> {
        self.map.get(key)
    }
    pub fn int(&self, key: &str) -> i64 {
        match self.map.get(key) {
            Some(Val::Int(v)) => *v,
            Some(Val::Num(v)) => v.floor() as i64,
            _ => 0,
        }
    }
    pub fn num(&self, key: &str) -> f64 {
        match self.map.get(key) {
            Some(Val::Int(v)) => *v as f64,
            Some(Val::Num(v)) => *v,
            _ => 0.0,
        }
    }
    pub fn str(&self, key: &str) -> &str {
        match self.map.get(key) {
            Some(Val::Str(v)) => v,
            _ => "",
        }
    }
    pub fn list(&self, key: &str) -> &[Data] {
        match self.map.get(key) {
            Some(Val::List(v)) => v,
            _ => &[],
        }
    }
}

fn clamp_int(v: Option<&Val>, lo: i64, hi: i64) -> i64 {
    let x = match v {
        Some(Val::Int(i)) => *i,
        Some(Val::Num(f)) if f.is_finite() => f.floor() as i64,
        _ => 0,
    };
    x.clamp(lo, hi)
}

fn write_fields(w: &mut Writer, schema: &[Field], data: &Data) {
    for (key, kind) in schema {
        let v = data.get(key);
        match kind {
            U8 => w.u8(clamp_int(v, 0, 0xFF) as u8),
            U16 => w.u16(clamp_int(v, 0, 0xFFFF) as u16),
            U32 => w.u32(clamp_int(v, 0, 0xFFFF_FFFF) as u32),
            I32 => w.i32(clamp_int(v, i32::MIN as i64, i32::MAX as i64) as i32),
            Fix => {
                let f = match v {
                    Some(Val::Int(i)) => *i as f64,
                    Some(Val::Num(f)) if f.is_finite() => *f,
                    _ => 0.0,
                };
                w.i32((f * 1000.0 + 0.5).floor().clamp(i32::MIN as f64, i32::MAX as f64) as i32)
            }
            Str => match v {
                Some(Val::Str(s)) => w.str(s),
                Some(Val::Int(i)) => w.str(&i.to_string()),
                Some(Val::Num(f)) => w.str(&f.to_string()),
                _ => w.str(""),
            },
            List(sub) => {
                let items: &[Data] = match v {
                    Some(Val::List(l)) => l,
                    _ => &[],
                };
                let n = items.len().min(255);
                w.u8(n as u8);
                for item in &items[..n] {
                    write_fields(w, sub, item);
                }
            }
        }
    }
}

fn read_fields(r: &mut Reader, schema: &[Field]) -> Result<Data, WireError> {
    let mut data = Data::new();
    for (key, kind) in schema {
        let v = match kind {
            U8 => Val::Int(r.u8()? as i64),
            U16 => Val::Int(r.u16()? as i64),
            U32 => Val::Int(r.u32()? as i64),
            I32 => Val::Int(r.i32()? as i64),
            Fix => Val::Num(r.i32()? as f64 / 1000.0),
            Str => Val::Str(r.str()?),
            List(sub) => {
                let n = r.u8()?;
                let mut items = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    items.push(read_fields(r, sub)?);
                }
                Val::List(items)
            }
        };
        data.map.insert(key.to_string(), v);
    }
    Ok(data)
}

/// Complete datagram (with length prefix).
pub fn encode(t: u8, data: &Data, reliable_seq: Option<u16>) -> Result<Vec<u8>, WireError> {
    let schema = schema(t).ok_or_else(|| WireError(format!("unknown message type {t}")))?;
    let mut w = Writer::new();
    w.u8(HEADER);
    match reliable_seq {
        None => w.u8(t),
        Some(seq) => {
            w.u8(msg::RELIABLE);
            w.u16(seq);
            w.u8(t);
        }
    }
    write_fields(&mut w, schema, data);
    frame(&w.into_bytes())
}

/// Body (without length prefix) -> (message type, reliable sequence, data).
pub fn decode(body: &[u8]) -> Result<(u8, Option<u16>, Data), WireError> {
    let mut r = Reader::new(body);
    if r.u8()? != HEADER {
        return Err(WireError("not a multiplayer packet".into()));
    }
    let mut t = r.u8()?;
    let mut seq = None;
    if t == msg::RELIABLE {
        seq = Some(r.u16()?);
        t = r.u8()?;
    }
    let schema = schema(t).ok_or_else(|| WireError(format!("unknown message type {t}")))?;
    Ok((t, seq, read_fields(&mut r, schema)?))
}

/// Difference of two u16 sequence numbers, -32768..32767.
pub fn seq_diff(a: u16, b: u16) -> i32 {
    ((a as i32 - b as i32 + 32768).rem_euclid(65536)) - 32768
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::unframe;

    #[test]
    fn roundtrip() {
        let d = Data::new()
            .with("serverTime", 123456)
            .with(
                "trains",
                vec![
                    Data::new().with("id", 5).with("segment", 507).with("distance", 12.3456).with("speed", 8.0),
                    Data::new().with("id", 6).with("segment", 1).with("distance", -1.0).with("speed", 0.0),
                ],
            );
        let dg = encode(msg::TRAIN_STATES, &d, None).unwrap();
        let (t, seq, back) = decode(unframe(&dg).unwrap()).unwrap();
        assert_eq!((t, seq), (msg::TRAIN_STATES, None));
        assert_eq!(back.int("serverTime"), 123456);
        let trains = back.list("trains");
        assert_eq!(trains.len(), 2);
        assert_eq!(trains[0].num("distance"), 12.346);
        assert_eq!(trains[1].num("distance"), -1.0);

        let dg = encode(msg::CHAT, &Data::new().with("fromId", 70000).with("text", "Hallo"), Some(65535)).unwrap();
        let (t, seq, back) = decode(unframe(&dg).unwrap()).unwrap();
        assert_eq!((t, seq), (msg::CHAT, Some(65535)));
        assert_eq!(back.int("fromId"), 65535); // clamped
        assert_eq!(back.str("text"), "Hallo");
    }

    #[test]
    fn seq() {
        assert_eq!(seq_diff(1, 65535), 2);
        assert_eq!(seq_diff(65535, 1), -2);
        assert_eq!(seq_diff(5, 5), 0);
    }

    /// The schemas equal the mod's Lua/MP_Protocol.lua (message ids, field names and kinds)
    /// and the protocol version equals MP_Config.lua. The mod is in
    /// mods/SWS2_Multiplayer; MP_MOD_DIR points at another copy.
    #[test]
    fn matches_lua() {
        let mod_dir = std::env::var_os("MP_MOD_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mods/SWS2_Multiplayer")
        });
        let lua_dir = mod_dir.join("Lua");
        let proto = std::fs::read_to_string(lua_dir.join("MP_Protocol.lua"))
            .unwrap_or_else(|e| panic!("{}: {e}", lua_dir.join("MP_Protocol.lua").display()));
        let config = std::fs::read_to_string(lua_dir.join("MP_Config.lua")).unwrap();
        let version: u16 = config
            .lines()
            .find(|l| l.contains("PROTOCOL_VERSION"))
            .and_then(|l| l.split('=').nth(1))
            .map(|v| v.trim().trim_end_matches(';').trim().parse().unwrap())
            .unwrap();
        assert_eq!(version, PROTOCOL_VERSION, "MP_Config.PROTOCOL_VERSION");

        // MP_Msg ids
        let mut ids = HashMap::new();
        let msg_block = &proto[proto.find("MP_Msg = {").unwrap()..];
        let msg_block = &msg_block[..msg_block.find("};").unwrap()];
        for line in msg_block.lines() {
            let line = line.split("--").next().unwrap().trim();
            if let Some((k, v)) = line.split_once('=') {
                if let Ok(id) = v.trim().trim_end_matches(',').trim().parse::<u8>() {
                    ids.insert(k.trim().to_string(), id);
                }
            }
        }
        for (id, n) in NAMES {
            assert_eq!(ids.get(*n), Some(id), "MP_Msg.{n}");
        }
        assert_eq!(ids.len(), NAMES.len(), "number of message types");

        // schemas: each line "[MP_Msg.X] = { ... }," possibly over two lines
        let schema_block = &proto[proto.find("MP_Protocol.SCHEMA = {").unwrap()..];
        let schema_block = &schema_block[..schema_block.find("\n};").unwrap()];
        let mut entries: Vec<(String, String)> = Vec::new();
        for line in schema_block.lines().skip(1) {
            let code = line.split("--").next().unwrap().trim();
            if code.is_empty() {
                continue;
            }
            if let Some(rest) = code.strip_prefix("[MP_Msg.") {
                let (n, body) = rest.split_once(']').unwrap();
                entries.push((n.to_string(), body.to_string()));
            } else if let Some(last) = entries.last_mut() {
                last.1.push_str(code);
            }
        }
        fn kinds(fields: &[Field]) -> String {
            fields
                .iter()
                .map(|(n, k)| match k {
                    List(sub) => format!("{n}:list({})", kinds(sub)),
                    k => format!("{n}:{}", format!("{k:?}").to_lowercase()),
                })
                .collect::<Vec<_>>()
                .join(",")
        }
        // the Lua table text as tokens: "{", "}" and strings
        fn tokens(text: &str) -> Vec<String> {
            let mut out = Vec::new();
            let mut chars = text.chars();
            while let Some(c) = chars.next() {
                match c {
                    '{' | '}' => out.push(c.to_string()),
                    '"' => out.push(chars.by_ref().take_while(|&c| c != '"').collect()),
                    _ => {}
                }
            }
            out
        }
        // { field* } where field = { "name", "kind" [, { field* }] }
        fn fields(t: &[String], i: &mut usize) -> String {
            assert_eq!(t[*i], "{");
            *i += 1;
            let mut out = Vec::new();
            while t[*i] != "}" {
                assert_eq!(t[*i], "{");
                let (name, kind) = (&t[*i + 1], &t[*i + 2]);
                *i += 3;
                if t[*i] == "{" {
                    out.push(format!("{name}:{kind}({})", fields(t, i)));
                } else {
                    out.push(format!("{name}:{kind}"));
                }
                assert_eq!(t[*i], "}");
                *i += 1;
            }
            *i += 1;
            out.join(",")
        }
        fn parse(text: &str) -> String {
            let t = tokens(text);
            fields(&t, &mut 0)
        }
        let mut seen = 0;
        for (n, body) in &entries {
            let id = ids[n];
            let rust = schema(id).unwrap_or_else(|| panic!("no Rust schema for {n}"));
            assert_eq!(parse(body), kinds(rust), "schema of {n}");
            seen += 1;
        }
        let with_schema = NAMES.iter().filter(|(id, _)| schema(*id).is_some()).count();
        assert_eq!(seen, with_schema, "every Rust schema exists in Lua");
    }
}
