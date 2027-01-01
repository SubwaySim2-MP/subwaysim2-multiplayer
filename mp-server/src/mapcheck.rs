//! Do a player's map and this server's data belong together?
//!
//! Trips are named by timetable, places by track segment and signal: with another version of
//! the map a player's trains would run on the wrong tracks or not at all: of a mod's map, or
//! of the game's own in an older game or another beta branch. The version in
//! a mod's mod.lua says little (authors rarely change it, loose files replace the pak's), so
//! the contents are compared: the game sends fingerprints of its own map (the mod's
//! Lua/MP_MapCheck.lua), this makes the same ones from the export. Hosts need no new export.
//! The game also looks for "is not the server's" in a reason to turn a player down, and then
//! names the mod that changes the map.
//!
//! - timetables: with JOIN_REQUEST, so another version is turned down before the map loads
//! - track (segments, how they are joined, total length): with MAP_CHECK when it has loaded
//! - signals: with MAP_CHECK, only logged. The game adds and removes some while it runs, with
//!   a DLC (the U4) and with the date (construction sites), and the mod skips a route of a
//!   signal it doesn't have.
//!
//! On the game's own maps a player's game also names its build ("df3001"). Another one is no
//! reason to turn anybody down: closed beta, public beta and release often have the same maps.
//! But where the builds are the same, other tracks come from a DLC or the date (data layers),
//! not from an update, and are only logged.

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

pub fn signals(map: &MapData, main_only: bool) -> String {
    fingerprint(map.signals.iter().filter(|s| s.main || !main_only).map(|s| {
        let mut h = Hash::new();
        h.text(&s.id);
        h.int(s.segment.unwrap_or(-1));
        h
    }))
}

/// "df3001-Steam" -> "df3001": the same build for everybody, wherever they have it from.
pub fn build(version: &str) -> Option<String> {
    let name: String = version.trim().chars().take_while(char::is_ascii_alphanumeric).take(20).collect();
    (!name.is_empty()).then_some(name)
}

/// What a player's map must be like.
#[derive(Debug, Clone)]
pub struct MapCheck {
    /// the map's mod: its pak is <name>_v1.pak or so (None: a map of the game)
    pub mod_name: Option<String>,
    /// as the log and the players see it: "map mod X", "map Berlin"
    what: String,
    /// the build of the game the map was exported with
    pub game_version: Option<String>,
    /// turn players down (false: only log, `check_map = false`)
    pub enforce: bool,
    pub timetables: String,
    pub segments: String,
    pub track_length: f64,
    /// of a mod's map all, else the main signals (only logged)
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
    pub fn new(map_name: &str, map: &MapData, data: &GameData, enforce: bool) -> MapCheck {
        let mod_name = map_name.strip_prefix("mods.").map(|rest| match &data.map_plugin {
            Some((_, name)) if !name.is_empty() => name.clone(),
            _ => rest.split('.').next().unwrap_or("").to_string(),
        });
        MapCheck {
            what: mod_name.as_ref().map_or_else(|| format!("map {map_name}"), |name| format!("map mod {name}")),
            game_version: data.game_version.clone(),
            enforce,
            timetables: timetables(data),
            segments: segments(map),
            track_length: track_length(map),
            signals: signals(map, mod_name.is_none()),
            mod_name,
        }
    }

    fn builds(&self, theirs: Option<&str>) -> String {
        let ours = self.game_version.as_deref().unwrap_or("an unknown version");
        format!("your game is {}, the server's map is from {ours}", theirs.unwrap_or("an unknown version"))
    }

    /// Timetables or tracks that don't go together.
    fn different(&self, what: &str, theirs: &str, ours: &str, build: Option<&str>) -> Verdict {
        if !self.enforce {
            Verdict::Warn(format!("{what} in the {} differ: {theirs}, the server has {ours}", self.what))
        } else if self.mod_name.is_some() {
            Verdict::Reject(format!(
                "Your version of the {} is not the server's ({what} differ). Install the version the host \
                 uses; if you have it, the host has to export the map again",
                self.what
            ))
        } else if build.is_some() && build == self.game_version.as_deref() {
            Verdict::Reject(format!("Your {} is not the server's ({what} differ), although the game is the same: does one of your mods change it?", self.what))
        } else {
            Verdict::Reject(format!(
                "Your {} is not the server's ({what} differ; {}). Update the game or choose another beta branch in \
                 Steam, or turn off mods that change the map; if your game is the newer one, the host has to export \
                 the map again",
                self.what,
                self.builds(build)
            ))
        }
    }

    /// At the join: the timetables of the player's map ("" if it isn't installed) and, for the
    /// game's own, the build of the game.
    pub fn check_join(&self, theirs: &str) -> Verdict {
        let mut words = theirs.split_whitespace();
        let (theirs, build) = (words.next().unwrap_or(""), words.next());
        if theirs.is_empty() {
            match &self.mod_name {
                Some(name) => Verdict::Reject(format!("This server's map needs the mod {name}, which you don't have installed")),
                None => Verdict::Warn(format!("the {} is not checked, this multiplayer mod is too old for it", self.what)),
            }
        } else if theirs == UNKNOWN {
            Verdict::Warn(format!("the game could not check the timetables of the {}", self.what))
        } else if theirs != self.timetables {
            self.different("the timetables", theirs, &self.timetables, build)
        } else {
            Verdict::Ok
        }
    }

    /// When the player's map has loaded.
    pub fn check_track(&self, segments: &str, length: f64, signals: &str) -> Verdict {
        if segments == UNKNOWN {
            return Verdict::Warn(format!("the game could not check the track of the {}", self.what));
        }
        // of the game's own maps: "main <fingerprint> <build>"
        let mut words = signals.strip_prefix("main ").unwrap_or(signals).split_whitespace();
        let (signals, build) = (words.next().unwrap_or(UNKNOWN), words.next());
        let same_build = self.mod_name.is_none() && build.is_some() && build == self.game_version.as_deref();
        if segments != self.segments || (length - self.track_length).abs() > LENGTH_TOLERANCE {
            let text = |s: &str, l: f64| format!("{s}, {l:.1} m");
            let (theirs, ours) = (text(segments, length), text(&self.segments, self.track_length));
            if same_build {
                return Verdict::Warn(format!("the same game, but the tracks in the {} differ: {theirs}, the server has {ours}", self.what));
            }
            return self.different("the tracks", &theirs, &ours, build);
        }
        if signals != self.signals {
            return Verdict::Warn(format!(
                "the track is the same, but not all signals of the {} are: {signals}, the server has {}",
                self.what, self.signals
            ));
        }
        Verdict::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin(game_version: Option<&str>) -> MapCheck {
        MapCheck {
            mod_name: None,
            what: "map Berlin".into(),
            game_version: game_version.map(String::from),
            enforce: true,
            timetables: "3:aa".into(),
            segments: "4:bb".into(),
            track_length: 100.0,
            signals: "5:cc".into(),
        }
    }

    fn rejects(v: Verdict, part: &str) -> bool {
        matches!(&v, Verdict::Reject(text) if text.contains(part))
    }

    #[test]
    fn builds() {
        assert_eq!(build("df3001-Steam").as_deref(), Some("df3001"));
        assert_eq!(build("df3001").as_deref(), Some("df3001"));
        assert_eq!(build(" "), None);
    }

    /// Only the contents count: other builds and branches with the same map may join.
    #[test]
    fn maps_of_the_game() {
        let c = berlin(Some("df3001"));
        for join in ["3:aa df3001", "3:aa df2997", "3:aa"] {
            assert_eq!(c.check_join(join), Verdict::Ok, "{join}");
        }
        assert!(rejects(c.check_join("3:ab df2997"), "your game is df2997, the server's map is from df3001"));
        assert!(rejects(c.check_join("3:ab df3001"), "one of your mods"));
        assert!(rejects(berlin(None).check_join("3:ab df2997"), "timetables differ"), "an export without a build");
        assert!(matches!(c.check_join(""), Verdict::Warn(_)), "an older mod says nothing");
        assert!(matches!(c.check_join("? df3001"), Verdict::Warn(_)));

        assert_eq!(c.check_track("4:bb", 101.0, "main 5:cc df2997"), Verdict::Ok);
        assert!(rejects(c.check_track("4:bc", 100.0, "main 5:cc df2997"), "your game is df2997, the server's map is from df3001"));
        assert!(rejects(berlin(None).check_track("4:bc", 100.0, "main 5:cc df2997"), "tracks differ"), "an export without a build");
        // a DLC or the date
        assert!(matches!(c.check_track("4:bc", 100.0, "main 5:cc df3001"), Verdict::Warn(_)));
        // signals: the U4's DLC, whatever the build
        for signals in ["main 5:cd df2997", "main 5:cd df3001", "main 5:cd"] {
            assert!(matches!(c.check_track("4:bb", 100.0, signals), Verdict::Warn(_)), "{signals}");
        }
        assert!(matches!(c.check_track("4:bb", 100.0, "?"), Verdict::Warn(_)));
        let lax = MapCheck { enforce: false, ..c };
        assert!(matches!(lax.check_track("4:bc", 100.0, "main 5:cc df2997"), Verdict::Warn(_)));

        let modded = MapCheck { mod_name: Some("TestMod".into()), what: "map mod TestMod".into(), ..lax };
        let modded = MapCheck { enforce: true, ..modded };
        assert!(rejects(modded.check_join("3:ab"), "timetables differ"));
        assert!(matches!(modded.check_track("4:bb", 100.0, "5:cd"), Verdict::Warn(_)));
    }
}
