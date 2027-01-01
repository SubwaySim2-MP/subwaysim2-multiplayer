//! Where the game keeps its files on Linux. It is a Windows game that Steam runs with Proton, so
//! `Documents` is inside the game's own Windows prefix, in the Steam library the game is in:
//! `<library>/steamapps/compatdata/<app>/pfx/drive_c/users/steamuser/Documents/My Games/SubwaySim 2`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::core::STEAM_APP_ID;

/// Where Steam itself can be, below the home folder: the distributions' packages, Flatpak, Snap.
const STEAM_ROOTS: &[&str] = &[
    ".steam/steam",
    ".steam/root",
    ".local/share/Steam",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ".var/app/com.valvesoftware.Steam/.steam/steam",
    "snap/steam/common/.local/share/Steam",
    "snap/steam/common/.steam/steam",
];

/// The libraries a `libraryfolders.vdf` names: its `"path"  "..."` lines.
fn library_paths(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| {
            let mut quoted = line.split('"').skip(1).step_by(2);
            (quoted.next()? == "path").then(|| quoted.next()).flatten()
        })
        .map(PathBuf::from)
        .collect()
}

/// Steam's libraries, each once.
fn libraries(home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut add = |dir: PathBuf| {
        // ~/.steam/steam is usually a link to ~/.local/share/Steam
        if let Ok(dir) = dir.canonicalize() {
            if !found.contains(&dir) {
                found.push(dir);
            }
        }
    };
    for root in STEAM_ROOTS.iter().map(|r| home.join(r)) {
        for list in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            if let Ok(text) = std::fs::read_to_string(root.join(list)) {
                library_paths(&text).into_iter().for_each(&mut add);
            }
        }
        add(root);
    }
    found
}

/// The game's folder, in the prefix Proton made for it. None before the game was started once.
/// With more than one prefix (the game was moved to another library), the one used last.
pub fn game_dir(home: &Path) -> Option<PathBuf> {
    let mut found: Vec<(Option<SystemTime>, PathBuf)> = Vec::new();
    for library in libraries(home) {
        let user = library.join(format!("steamapps/compatdata/{STEAM_APP_ID}/pfx/drive_c/users/steamuser"));
        if !user.is_dir() {
            continue;
        }
        // older prefixes call it "My Documents"
        let documents = ["Documents", "My Documents"].map(|d| user.join(d)).into_iter().find(|d| d.is_dir());
        let dir = documents.unwrap_or_else(|| user.join("Documents")).join("My Games").join("SubwaySim 2");
        // the game writes its log anew at every start
        let used = std::fs::metadata(dir.join("log.txt")).or_else(|_| std::fs::metadata(&dir)).and_then(|m| m.modified());
        found.push((used.ok(), dir));
    }
    found.into_iter().max_by_key(|(used, _)| *used).map(|(_, dir)| dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_games_prefix() {
        let home = std::env::temp_dir().join(format!("mp-proton-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let steam = home.join(".local/share/Steam");
        let other = home.join("games/SteamLibrary");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(game_dir(&home), None, "the game was never started");

        let vdf = format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t\t\"label\"\t\t\"\"\n\t}}\n}}\n", other.display());
        std::fs::write(steam.join("steamapps/libraryfolders.vdf"), vdf).unwrap();
        let user = other.join(format!("steamapps/compatdata/{STEAM_APP_ID}/pfx/drive_c/users/steamuser"));
        std::fs::create_dir_all(user.join("Documents/My Games/SubwaySim 2")).unwrap();
        let found = game_dir(&home).unwrap();
        assert_eq!(found, user.canonicalize().unwrap().join("Documents/My Games/SubwaySim 2"));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
