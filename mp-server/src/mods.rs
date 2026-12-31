//! The mods players need on this server, and the checksums of the versions that will do.
//!
//! `MP_Mods.toml` lies next to the map's exports. The launcher writes it on the host's PC from
//! the paks in the game's Mods folder (`mp-launcher mods`):
//!
//! ```toml
//! [mods.SomeTram]
//! sha256 = ["<64 hex digits>"]   # more than one: any of them, for the days of an update
//! ```
//!
//! It may list any mods: which ones the server needs it knows itself, from the map, the trains
//! of the timetables and the repaints of the config, plus `required_mods`. A mod only the
//! repaints use may be made optional (`optional_mods`): who doesn't have it sees the original
//! train. Without a checksum a mod is not checked.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mp_proto::mods::{is_checksum, is_mod_name, Installed, Problem, Wanted};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::FileConfig;
use crate::gamedata::GameData;
use crate::maps;

pub const FILE_NAME: &str = "MP_Mods.toml";
/// More a player can't say about a server's mods.
const MAX_REPORTED: usize = 64;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    mods: BTreeMap<String, Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    sha256: Vec<String>,
}

/// Mod name -> its checksums.
pub type Checksums = BTreeMap<String, Vec<String>>;

fn parse(text: &str) -> Result<Checksums, String> {
    let file: File = toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let mut out = Checksums::new();
    for (name, entry) in file.mods {
        if !is_mod_name(&name) {
            return Err(format!("{name:?} is no name of a mod"));
        }
        if let Some(bad) = entry.sha256.iter().find(|s| !is_checksum(s)) {
            return Err(format!("{name}: {bad:?} is no SHA-256 (64 hex digits)"));
        }
        out.insert(name, entry.sha256.iter().map(|s| s.to_ascii_lowercase()).collect());
    }
    Ok(out)
}

/// The newest MP_Mods.toml in the data folder and where the game writes its exports.
pub fn load(data_dir: &Path) -> Result<Option<(PathBuf, Checksums)>, String> {
    let Some(path) = maps::find_file(FILE_NAME, data_dir) else { return Ok(None) };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let sums = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some((path, sums)))
}

/// "mods.<mod>.<content>" -> "<mod>"
fn mod_of(content: &str) -> Option<&str> {
    content.strip_prefix("mods.")?.split('.').next().filter(|n| !n.is_empty())
}

/// The mods this server needs that have checksums, and what the host should know.
pub fn wanted(sums: &Checksums, map_name: &str, data: Option<&GameData>, config: &FileConfig) -> (Vec<Wanted>, Vec<String>) {
    let mut needed: BTreeSet<&str> = config.required_mods.iter().map(|n| n.trim()).collect();
    needed.extend(mod_of(map_name));
    if let Some(d) = data {
        needed.extend(d.timetables.values().flat_map(|t| &t.compositions).filter_map(|(name, _)| mod_of(name)));
    }
    let repaints: BTreeSet<&str> = config.repaints.values().flat_map(|v| v.iter()).filter(|(_, w)| **w > 0.0).filter_map(|(name, _)| mod_of(name)).collect();

    let mut notes = Vec::new();
    for name in &config.optional_mods {
        if needed.contains(name.trim()) {
            notes.push(format!("optional_mods: {name} stays required, the map, its timetables or required_mods need it"));
        } else if !repaints.contains(name.trim()) {
            notes.push(format!("optional_mods: no repaint is from {name}"));
        }
    }
    let mut out = Vec::new();
    for name in needed.union(&repaints) {
        match sums.get(*name).filter(|s| !s.is_empty()) {
            Some(sha256) => out.push(Wanted {
                name: name.to_string(),
                sha256: sha256.clone(),
                optional: !needed.contains(name) && config.optional_mods.iter().any(|o| o.trim() == *name),
            }),
            None => notes.push(format!("no checksum of the mod {name} in {FILE_NAME}: players' versions of it are not checked")),
        }
    }
    (out, notes)
}

/// For the server info: the launcher checks the mods before it starts the game.
pub fn to_json(wanted: &[Wanted]) -> Value {
    wanted.iter().map(|w| json!({"name": w.name, "sha256": w.sha256, "optional": w.optional})).collect()
}

fn installed(report: &Value) -> Vec<Installed> {
    let list = report.get("mods").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    list.iter()
        .take(MAX_REPORTED)
        .filter_map(|m| {
            Some(Installed {
                name: m.get("name")?.as_str()?.to_string(),
                sha256: m.get("sha256").and_then(Value::as_str).map(String::from),
                loose: m.get("loose").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

/// A player's report (`{"type": "mods"}`): the reason to turn them down, if there is one.
pub fn check(wanted: &[Wanted], report: &Value) -> Result<(), String> {
    let problems = mp_proto::mods::problems(wanted, &installed(report));
    if problems.is_empty() {
        return Ok(());
    }
    let texts: Vec<String> = problems
        .iter()
        .map(|(name, problem)| match problem {
            Problem::Missing => format!("{name} is not installed"),
            Problem::OtherVersion => format!("your {name} is another version than the server's"),
            Problem::Loose => format!("Lua files in your Mods folder replace those of {name}"),
        })
        .collect();
    Err(format!("Your mods don't match this server: {}", texts.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file() {
        let a = "A".repeat(64);
        let sums = parse(&format!("\u{feff}# comment\n[mods.Tram]\nsha256 = [\"{a}\"]\n")).unwrap();
        assert_eq!(sums["Tram"], ["a".repeat(64)]);
        assert!(parse("").unwrap().is_empty());
        assert!(parse("[mods.Tram]\nsha256 = [\"abc\"]").unwrap_err().contains("no SHA-256"));
        assert!(parse(&format!("[mods.\"../x\"]\nsha256 = [\"{a}\"]")).unwrap_err().contains("no name"));
        assert!(parse("[mods.Tram]\nsha = []").is_err());
    }

    #[test]
    fn what_a_server_needs() {
        let sum = |c: &str| vec![c.repeat(64)];
        let sums = Checksums::from([("Map".into(), sum("a")), ("Paint".into(), sum("b")), ("Unused".into(), sum("c"))]);
        let config = FileConfig::parse(
            "optional_mods = [\"Paint\", \"Map\"]\n[repaints.HK_1x]\n\"mods.Paint.HK_1x\" = 1\n\"mods.Other.HK_1x\" = 1\n\"mods.Off.HK\" = 0\nHK_1x = 1",
        )
        .unwrap();
        let (wanted, notes) = wanted(&sums, "mods.Map.Test", None, &config);
        let short: Vec<(&str, bool)> = wanted.iter().map(|w| (w.name.as_str(), w.optional)).collect();
        assert_eq!(short, [("Map", false), ("Paint", true)]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("Map stays required") && notes[1].contains("no checksum of the mod Other"));

        let has = |mods: Value| check(&wanted, &json!({"type": "mods", "mods": mods}));
        assert_eq!(has(json!([{"name": "Map", "sha256": "a".repeat(64)}])), Ok(()));
        assert!(has(json!([])).unwrap_err().contains("Map is not installed"));
        assert!(has(json!([{"name": "Map", "sha256": "b".repeat(64)}])).unwrap_err().contains("another version"));
        assert!(check(&wanted, &json!({"mods": 5})).is_err());

        let (none, _) = super::wanted(&sums, "Berlin", None, &FileConfig::default());
        assert!(none.is_empty(), "a map of the game without repaints needs no mod");
        let extra = FileConfig::parse("required_mods = [\"Unused\"]").unwrap();
        assert_eq!(super::wanted(&sums, "Berlin", None, &extra).0[0].name, "Unused");
    }
}
