//! Do a player's map mod and this server's data belong together?
//!
//! Trips are named by timetable, places by track segment and signal: with another version of
//! a mod's map a player's trains would run on the wrong tracks or not at all. The version in
//! a mod's mod.lua says little (authors rarely change it, loose files replace the pak's), so
//! the contents are compared: the game sends fingerprints of its own map (the mod's
//! Lua/MP_MapCheck.lua), this makes the same ones from the export. Hosts need no new export.
//!
//! - timetables: with JOIN_REQUEST, so another version is turned down before the map loads
//! - track (segments, how they are joined, total length): with MAP_CHECK when it has loaded
//! - signals: only logged. The game may add and remove signals while it runs.
//!
//! Only for maps of mods: the game's own maps are the same for everybody.

use crate::gamedata::{GameData, Timetable};
use crate::mapdata::MapData;

/// What the game sends when it could not make a fingerprint.
pub const UNKNOWN: &str = "?";
/// Metres the total track length may differ (the export rounds each segment to 1 mm).
const LENGTH_TOLERANCE: f64 = 2.0;

const M: [i64; 2] = [2_147_483_647, 2_147_483_629];
const A: [i64; 2] = [48_271, 69_621];
const FOLD: i64 = 67_108_859;
const SEED: [i64; 2] = [17, 17];
const LIMIT: i64 = 1 << 31;

/// Two hashes side by side; the steps are those of MP_MapCheck.lua.
#[derive(Clone, Copy)]
struct Hash([i64; 2]);

impl Hash {
    fn new() -> Hash {
        Hash(SEED)
    }

    fn pair(&mut self, v: [i64; 2]) {
        for i in 0..2 {
            self.0[i] = (self.0[i] * A[i] + v[i].rem_euclid(LIMIT)) % M[i];
        }
    }

    fn int(&mut self, v: i64) {
        self.pair([v, v]);
    }

    fn text(&mut self, text: &str) {
        let mut h = Hash::new();
        for b in text.bytes() {
            h.int(b as i64);
        }
        self.pair(h.finish());
    }

    fn finish(self) -> [i64; 2] {
        [0, 1].map(|i| {
            let folded = self.0[i] % FOLD;
            (folded * folded + self.0[i]) % M[i]
        })
    }
}

/// The records added up: their order does not matter.
fn fingerprint(records: impl Iterator<Item = Hash>) -> String {
    let (mut count, mut sum) = (0, [0i64; 2]);
    for r in records {
        let h = r.finish();
        count += 1;
        for i in 0..2 {
            sum[i] = (sum[i] + h[i]) % M[i];
        }
    }
    format!("{count}:{:08x}{:08x}", sum[0], sum[1])
}

fn thousandths(n: f64) -> i64 {
    (n * 1000.0 + 0.5).floor() as i64
}

fn timetable(tt: &Timetable) -> Hash {
    let mut stops = Hash::new();
    for s in &tt.stops {
        stops.text(&s.station);
        stops.text(s.platform.as_deref().unwrap_or(""));
        stops.int(thousandths(s.departure));
    }
    let mut h = Hash::new();
    h.text(&tt.line);
    h.int(thousandths(tt.departure_time));
    h.int(tt.day_mask.unwrap_or(-1));
    h.int(tt.is_service_run as i64);
    h.int(tt.stops.len() as i64);
    h.pair(stops.finish());
    h
}

pub fn timetables(data: &GameData) -> String {
    fingerprint(data.schedule.iter().filter_map(|id| data.timetables.get(id)).map(|tt| timetable(tt)))
}

pub fn segments(map: &MapData) -> String {
    fingerprint(map.segments.values().map(|s| {
        let mut next = s.next.clone();
        next.sort_unstable();
        let mut h = Hash::new();
        h.int(s.id);
        h.int(s.reverse.unwrap_or(-1));
        h.int(next.len() as i64);
        for n in next {
            h.int(n);
        }
        h
    }))
}

/// Metres of track, each segment counted once.
pub fn track_length(map: &MapData) -> f64 {
    map.segments.values().filter(|s| s.reverse.is_none_or(|r| s.id < r)).map(|s| s.length).sum()
}

pub fn signals(map: &MapData) -> String {
    fingerprint(map.signals.iter().map(|s| {
        let mut h = Hash::new();
        h.text(&s.id);
        h.int(s.segment.unwrap_or(-1));
        h
    }))
}

/// What the players of a mod's map must have.
#[derive(Debug, Clone)]
pub struct MapCheck {
    /// the mod's name: its pak is <name>_v1.pak or so
    pub mod_name: String,
    /// turn players down (false: only log, `check_map_mod = false`)
    pub enforce: bool,
    pub timetables: String,
    pub segments: String,
    pub track_length: f64,
    pub signals: String,
}

/// The result of a check.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Ok,
    /// let the player in, but say this in the log
    Warn(String),
    /// turn the player down, for this reason
    Reject(String),
}

impl MapCheck {
    /// None for the game's own maps.
    pub fn new(map_name: &str, map: &MapData, data: &GameData, enforce: bool) -> Option<MapCheck> {
        let from_name = map_name.strip_prefix("mods.")?.split('.').next().unwrap_or("");
        let mod_name = match &data.map_plugin {
            Some((_, name)) if !name.is_empty() => name.clone(),
            _ => from_name.to_string(),
        };
        Some(MapCheck {
            mod_name,
            enforce,
            timetables: timetables(data),
            segments: segments(map),
            track_length: track_length(map),
            signals: signals(map),
        })
    }

    fn different(&self, what: &str, theirs: &str, ours: &str) -> Verdict {
        if self.enforce {
            Verdict::Reject(format!(
                "Your version of the map mod {} is not the server's ({what} differ). Install the version the host \
                 uses; if you have it, the host has to export the map again",
                self.mod_name
            ))
        } else {
            Verdict::Warn(format!("{what} in the map mod {} differ: {theirs}, the server has {ours}", self.mod_name))
        }
    }

    /// At the join: the timetables of the player's map ("" if it isn't installed).
    pub fn check_join(&self, theirs: &str) -> Verdict {
        if theirs.is_empty() {
            Verdict::Reject(format!("This server's map needs the mod {}, which you don't have installed", self.mod_name))
        } else if theirs == UNKNOWN {
            Verdict::Warn(format!("the game could not check the timetables of the map mod {}", self.mod_name))
        } else if theirs != self.timetables {
            self.different("the timetables", theirs, &self.timetables)
        } else {
            Verdict::Ok
        }
    }

    /// When the player's map has loaded.
    pub fn check_track(&self, segments: &str, length: f64, signals: &str) -> Verdict {
        if segments == UNKNOWN {
            return Verdict::Warn(format!("the game could not check the track of the map mod {}", self.mod_name));
        }
        if segments != self.segments || (length - self.track_length).abs() > LENGTH_TOLERANCE {
            let text = |s: &str, l: f64| format!("{s}, {l:.1} m");
            return self.different("the tracks", &text(segments, length), &text(&self.segments, self.track_length));
        }
        if signals != self.signals {
            return Verdict::Warn(format!(
                "the track is the same, but not all signals of the map mod {} are: {signals}, the server has {}",
                self.mod_name, self.signals
            ));
        }
        Verdict::Ok
    }
}
