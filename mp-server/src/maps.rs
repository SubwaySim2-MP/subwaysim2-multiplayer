//! The maps a server has data for, and finding one by name.
//!
//! A map is known by its content name as the game reports it (g_scenario.mapName):
//! "Berlin", "Hamburg", or for a mod's map "mods.<mod>.<map>". Its two files, both made
//! in the game by the SWS2_MultiplayerServerExport mod (Ctrl+Shift+E in a Sandbox game):
//! - the map export `MP_Map_<name>.lua` (the track network),
//! - the game data `MP_Data_<name>.lua` (stations, timetables, day plans, interlockings);
//!   `MP_Data_<name>.json` works too.
//!
//! Both hold JSON despite the extension. The server looks for them in its data folder and
//! in Documents/My Games/SubwaySim 2 (where the game writes them; a Linux host copies them
//! into the data folder) and takes the newest, so exporting again always counts. Every character other than letters, digits, '_'
//! and '-' in the name is replaced by '_'.

use std::path::{Path, PathBuf};

pub fn safe_name(map_name: &str) -> String {
    map_name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// Where the game writes its map exports (Windows: Documents, even if moved).
pub fn game_export_dir() -> Option<PathBuf> {
    Some(dirs::document_dir()?.join("My Games").join("SubwaySim 2"))
}

pub fn export_file_name(map_name: &str) -> String {
    format!("MP_Map_{}.lua", safe_name(map_name))
}

/// The file changed last; the first of equally old ones.
fn newest(paths: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for path in paths {
        let Ok(time) = std::fs::metadata(&path).and_then(|m| m.modified()) else { continue };
        if best.as_ref().is_none_or(|(t, _)| time > *t) {
            best = Some((time, path));
        }
    }
    best.map(|(_, path)| path)
}

/// The map export for a map: the newest in the data folder and where the game writes it.
pub fn find_export(map_name: &str, data_dir: &Path) -> Option<PathBuf> {
    let name = export_file_name(map_name);
    newest(data_dirs(data_dir).into_iter().map(|dir| dir.join(&name)))
}

/// Another file of the host: the newest in the data folder and where the game writes.
pub fn find_file(name: &str, data_dir: &Path) -> Option<PathBuf> {
    newest(data_dirs(data_dir).into_iter().map(|dir| dir.join(name)))
}

pub fn data_path(map_name: &str, data_dir: &Path) -> PathBuf {
    data_dir.join(format!("MP_Data_{}.json", safe_name(map_name)))
}

/// The names a map's game data file can have: the importer's `.json`, the export mod's `.lua`.
pub fn data_file_names(map_name: &str) -> [String; 2] {
    let safe = safe_name(map_name);
    [format!("MP_Data_{safe}.json"), format!("MP_Data_{safe}.lua")]
}

fn is_data_file_name(fname: &str) -> bool {
    fname.starts_with("MP_Data_") && (fname.ends_with(".json") || fname.ends_with(".lua"))
}

/// Folders searched for a map's files: the data folder and where the game writes.
pub fn data_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data_dir.to_path_buf()];
    if let Some(game) = game_export_dir() {
        if game != data_dir {
            dirs.push(game);
        }
    }
    dirs
}

/// The game data file for a map: the newest in the data folder and where the game writes.
pub fn find_data(map_name: &str, data_dir: &Path) -> Option<PathBuf> {
    let names = data_file_names(map_name);
    newest(data_dirs(data_dir).into_iter().flat_map(|dir| names.iter().map(move |n| dir.join(n)).collect::<Vec<_>>()))
}

/// "mods.<mod>.<map>" -> "<map>"; other names stay.
pub fn short_name(map_name: &str) -> &str {
    if map_name.starts_with("mods.") {
        map_name.rsplit('.').next().unwrap_or(map_name)
    } else {
        map_name
    }
}

#[derive(Debug, Clone)]
pub struct MapInfo {
    pub name: String,
    pub level: String,
}

impl MapInfo {
    pub fn matches(&self, name: &str) -> bool {
        let n = name.to_lowercase();
        [self.name.to_lowercase(), self.level.to_lowercase(), short_name(&self.name).to_lowercase(), safe_name(&self.name).to_lowercase()]
            .contains(&n)
    }
}

/// The value of a "key": "text" pair near the start of a JSON file.
fn head_value(head: &str, key: &str) -> Option<String> {
    let i = head.find(&format!("\"{key}\""))?;
    let rest = &head[i + key.len() + 2..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => out.push(chars.next()?),
            c => out.push(c),
        }
    }
    None
}

/// MapInfo for every game data file in the data folder and where the game writes, by
/// name.
pub fn available(data_dir: &Path) -> Vec<MapInfo> {
    let mut out: Vec<MapInfo> = Vec::new();
    for dir in data_dirs(data_dir) {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| is_data_file_name(&e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .collect();
        paths.sort_by_key(|p| (p.extension().is_some_and(|x| x == "lua"), p.clone()));
        for path in paths {
            let Ok(mut f) = std::fs::File::open(&path) else { continue };
            let mut buf = vec![0u8; 4096];
            use std::io::Read;
            let n = f.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]);
            if let (Some(name), Some(level)) = (head_value(&head, "mapName"), head_value(&head, "levelName")) {
                if !out.iter().any(|i| i.name == name) {
                    out.push(MapInfo { name, level });
                }
            }
        }
    }
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

pub fn describe(infos: &[MapInfo], data_dir: &Path) -> String {
    if infos.is_empty() {
        return "none".into();
    }
    infos
        .iter()
        .map(|i| {
            if find_export(&i.name, data_dir).is_some() {
                i.name.clone()
            } else {
                format!("{} (no map export yet)", i.name)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The full map name for `name` (full, short or level name) among the maps with game data;
/// with no name, the only one there is.
pub fn resolve(name: &str, data_dir: &Path) -> Result<String, String> {
    let infos = available(data_dir);
    if name.is_empty() {
        return match infos.len() {
            1 => Ok(infos[0].name.clone()),
            0 => Err(format!(
                "no game data in {}: export the map in the game (SWS2_MultiplayerServerExport mod, Ctrl+Shift+E in a Sandbox game) and copy MP_Map_<map>.lua and MP_Data_<map>.lua here",
                data_dir.display()
            )),
            _ => Err(format!("pass --map NAME; maps with game data: {}", describe(&infos, data_dir))),
        };
    }
    let exact: Vec<&MapInfo> = infos.iter().filter(|i| i.name == name).collect();
    let found: Vec<&MapInfo> = if exact.is_empty() { infos.iter().filter(|i| i.matches(name)).collect() } else { exact };
    match found.len() {
        1 => Ok(found[0].name.clone()),
        0 => Ok(name.to_string()), // no data yet: the caller reports what is missing
        _ => Err(format!(
            "map {name:?} is ambiguous: {}",
            describe(&found.into_iter().cloned().collect::<Vec<_>>(), data_dir)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_file_wins() {
        let dir = std::env::temp_dir().join(format!("mp_maps_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, age: u64| {
            let path = dir.join(name);
            let time = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::create(&path).unwrap().set_modified(time).unwrap();
            path
        };
        let old = file("MP_Data_Newest_Test.json", 100);
        let new = file("MP_Data_Newest_Test.lua", 10);
        assert_eq!(newest([old.clone(), new.clone(), dir.join("missing")]), Some(new.clone()));
        assert_eq!(find_data("Newest Test", &dir), Some(new.clone()), "an old .json doesn't hide a new export");
        std::fs::remove_file(&new).unwrap();
        assert_eq!(find_data("Newest Test", &dir), Some(old));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names() {
        assert_eq!(safe_name("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"), "mods_UBahnSimBerlin_Gesamt_Berlin_Grossprofil");
        assert_eq!(short_name("mods.X.Y"), "Y");
        assert_eq!(short_name("Berlin"), "Berlin");
        let head = r#"{"format": "x", "mapName": "mods.A.B", "levelName": "Lvl\"1", "x": 1"#;
        assert_eq!(head_value(head, "mapName").as_deref(), Some("mods.A.B"));
        assert_eq!(head_value(head, "levelName").as_deref(), Some("Lvl\"1"));
        assert!(is_data_file_name("MP_Data_Berlin.json") && is_data_file_name("MP_Data_Berlin.lua"));
        assert!(!is_data_file_name("MP_Map_Berlin.lua") && !is_data_file_name("MP_Data_Berlin.txt"));
        assert_eq!(data_file_names("mods.A.B")[1], "MP_Data_mods_A_B.lua");
    }
}
