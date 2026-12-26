//! Recordings of what AI trains did: from a singleplayer game (the export mod's
//! MPX_Recorder.lua, files `MP_Record_*.lua`) or from the server's own traffic
//! (`world::recorder`). `compare` puts them side by side.
//!
//! A recording is a header and records in the order they happened; times are minutes since
//! midnight of the header's date. The Lua module describes the file format.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::json::{as_f64, as_i64, as_str, obj_get, truthy};

pub const FORMAT: &str = "SWS2_Multiplayer.recording";
pub const VERSION: i64 = 1;
/// km/h: no limit
pub const NONE: f64 = 999.0;

/// The kinds of speed limits the game keeps apart, in the order of `Event::Limits`.
pub const LIMIT_NAMES: [&str; 5] = ["signal", "sign", "temporary sign", "track", "vehicle"];
pub const TRACK: usize = 3;
pub const VEHICLE: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub map: String,
    /// days since 1970-01-01
    pub day: i64,
    /// when the game placed its first trains
    pub session_start: f64,
    /// when the recording starts
    pub from: f64,
    pub density: i64,
    /// loaded from a savegame: its trains are not those of a fresh start
    pub savegame: bool,
}

/// A place on the track: segment and metres on it.
pub type Place = (i64, f64);

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// a train appears, or is there when the recording starts
    On { stop: usize, platform: String, length: f64, at: Place },
    /// no room for a trip's train
    Fail { stop: usize, platform: String, reason: String },
    Off,
    /// it stands at a stop
    Arrive { stop: usize, platform: String, at: Place },
    /// it starts to move
    Depart { stop: usize },
    /// a signal shows its route; aspect "": not known
    Route { signal: String, target: String, aspect: String, speed: f64 },
    /// it passes a main signal
    Pass { signal: String, aspect: String, speed: f64 },
    /// its limits, km/h, when one changes
    Limits { at: Place, limits: [f64; 5], bodiless: bool },
    /// where it is, km/h
    At { at: Place, speed: f64, bodiless: bool },
    /// a player drives it
    Player,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub t: f64,
    /// a number for the train within the recording; 0 for `Fail`
    pub train: u32,
    /// the game's id of the trip, with its date
    pub trip: String,
    pub event: Event,
}

#[derive(Debug, Clone)]
pub struct Recording {
    pub header: Header,
    pub records: Vec<Record>,
    /// the last moment recorded
    pub to: f64,
}

impl Recording {
    /// Reads the parts of a recording, in their order.
    pub fn load(parts: &[PathBuf]) -> Result<Recording, String> {
        let mut out: Option<Recording> = None;
        for path in parts {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            Self::read_part(&text, &mut out).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        out.ok_or_else(|| "no recording".into())
    }

    fn read_part(text: &str, out: &mut Option<Recording>) -> Result<(), String> {
        let mut lines = text.trim_start_matches('\u{feff}').lines().filter(|l| !l.trim().is_empty());
        let head: Value = serde_json::from_str(lines.next().ok_or("empty")?).map_err(|e| format!("header: {e}"))?;
        let header = parse_header(&head)?;
        let recording = out.get_or_insert_with(|| Recording { to: header.from, header: header.clone(), records: Vec::new() });
        if recording.header != header {
            return Err("belongs to another recording".into());
        }
        for (n, line) in lines.enumerate() {
            let v: Value = serde_json::from_str(line).map_err(|e| format!("line {}: {e}", n + 2))?;
            let v = v.as_array().ok_or_else(|| format!("line {}: no record", n + 2))?;
            recording.to = recording.to.max(num(v, 1));
            // kinds a newer recorder may have are left out
            recording.records.extend(parse_record(v));
        }
        Ok(())
    }
}

fn parse_header(v: &Value) -> Result<Header, String> {
    if as_str(obj_get(v, "format")) != Some(FORMAT) {
        return Err("not a recording of the export mod".into());
    }
    let version = as_i64(obj_get(v, "version")).unwrap_or(0);
    if version != VERSION {
        return Err(format!("recording version {version}, this program reads {VERSION}"));
    }
    let date = as_str(obj_get(v, "date")).unwrap_or("");
    let from = as_f64(obj_get(v, "from")).ok_or("no start time")?;
    Ok(Header {
        map: as_str(obj_get(v, "mapName")).unwrap_or("").to_string(),
        day: crate::dates::parse_iso(date).ok_or_else(|| format!("bad date {date:?}"))?,
        session_start: as_f64(obj_get(v, "sessionStart")).unwrap_or(from).min(from),
        from,
        density: as_i64(obj_get(v, "density")).unwrap_or(3),
        savegame: truthy(obj_get(v, "savegame")),
    })
}

fn num(v: &[Value], i: usize) -> f64 {
    v.get(i).and_then(Value::as_f64).unwrap_or(0.0)
}

fn text(v: &[Value], i: usize) -> String {
    v.get(i).and_then(Value::as_str).unwrap_or("").to_string()
}

fn parse_record(v: &[Value]) -> Option<Record> {
    let place = |i: usize| (num(v, i) as i64, num(v, i + 1));
    let index = |i: usize| num(v, i).max(0.0) as usize;
    let kind = v.first()?.as_str()?;
    if kind == "fail" {
        let event = Event::Fail { stop: index(3), platform: text(v, 4), reason: text(v, 5) };
        return Some(Record { t: num(v, 1), train: 0, trip: text(v, 2), event });
    }
    let event = match kind {
        "on" => Event::On { stop: index(4), platform: text(v, 5), length: num(v, 6), at: place(7) },
        "off" => Event::Off,
        "arr" => Event::Arrive { stop: index(4), platform: text(v, 5), at: place(6) },
        "dep" => Event::Depart { stop: index(4) },
        "route" => Event::Route { signal: text(v, 4), target: text(v, 5), aspect: text(v, 6), speed: num(v, 7) },
        "pass" => Event::Pass { signal: text(v, 4), aspect: text(v, 5), speed: num(v, 6) },
        "lim" => Event::Limits { at: place(4), limits: std::array::from_fn(|k| num(v, 6 + k)), bodiless: num(v, 11) != 0.0 },
        "at" => Event::At { at: place(4), speed: num(v, 6), bodiless: num(v, 7) != 0.0 },
        "player" => Event::Player,
        _ => return None,
    };
    Some(Record { t: num(v, 1), train: num(v, 2) as u32, trip: text(v, 3), event })
}

/// "MP_Record_Berlin_20261226_060000" of "MP_Record_Berlin_20261226_060000_003.lua".
fn base_name(file: &str) -> Option<&str> {
    let (base, part) = file.strip_suffix(".lua")?.rsplit_once('_')?;
    (base.starts_with("MP_Record_") && part.len() >= 3 && part.bytes().all(|b| b.is_ascii_digit())).then_some(base)
}

/// All parts of the recording a file belongs to, in their order. `path` may also be the name
/// without the part's number.
pub fn parts_of(path: &Path) -> Result<Vec<PathBuf>, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let base = base_name(&name).unwrap_or(&name).to_string();
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut parts: Vec<PathBuf> =
        entries.flatten().filter(|e| base_name(&e.file_name().to_string_lossy()) == Some(base.as_str())).map(|e| e.path()).collect();
    if parts.is_empty() {
        return Err(format!("no recording {}", path.display()));
    }
    parts.sort();
    Ok(parts)
}

/// The newest recording in the folders.
pub fn newest(dirs: &[PathBuf]) -> Option<PathBuf> {
    let files = dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flat_map(|entries| entries.flatten());
    let recordings = files.filter(|e| base_name(&e.file_name().to_string_lossy()).is_some());
    recordings.filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).max().map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_parts() {
        assert_eq!(base_name("MP_Record_Berlin_20261226_060000_003.lua"), Some("MP_Record_Berlin_20261226_060000"));
        assert_eq!(base_name("MP_Record_Berlin_20261226_060000.lua"), Some("MP_Record_Berlin_20261226"));
        assert_eq!(base_name("MP_Map_Berlin_001.lua"), None);
    }

    #[test]
    fn reads_parts_and_leaves_out_what_it_does_not_know() {
        let head = r#"{"format":"SWS2_Multiplayer.recording","version":1,"mapName":"X","date":"2026-12-26","sessionStart":360,"from":361.5,"density":3}"#;
        let mut out = None;
        Recording::read_part(&format!("\u{feff}{head}\n[\"pass\",362,7,\"a\",\"S1\",\"Hp1\",999]\n[\"new\",362.5,7]\n"), &mut out).unwrap();
        Recording::read_part(&format!("{head}\n[\"end\",367]\n"), &mut out).unwrap();
        let r = out.as_ref().unwrap();
        assert_eq!((r.records.len(), r.to, r.header.from), (1, 367.0, 361.5));
        assert_eq!(r.records[0].event, Event::Pass { signal: "S1".into(), aspect: "Hp1".into(), speed: 999.0 });
        assert!(Recording::read_part(&head.replace("361.5", "400"), &mut out).is_err(), "another recording");
    }
}
