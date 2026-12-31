//! The player's mods and those a server needs (mp_proto::mods): checked before the game
//! starts, and for hosts the file with the checksums of their own (`mp-launcher mods`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use mp_proto::mods::{self, Installed, Problem, Wanted};
use serde::Deserialize;

use crate::core::MOD_NAME;
use crate::lang::german;

pub const FILE_NAME: &str = "MP_Mods.toml";
/// The host's other mod of ours; players don't need it.
const EXPORT_MOD: &str = "SWS2_MultiplayerServerExport";

/// A mod in a server's info.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ServerMod {
    pub name: String,
    pub sha256: Vec<String>,
    pub optional: bool,
}

/// The server's mods; an error if it names one that no mod can have.
pub fn wanted(list: &[ServerMod]) -> Result<Vec<Wanted>, String> {
    if let Some(bad) = list.iter().find(|m| !mods::is_mod_name(&m.name)) {
        return Err(format!("the server asks for a mod with an impossible name: {:?}", bad.name));
    }
    Ok(list.iter().map(|m| Wanted { name: m.name.clone(), sha256: m.sha256.clone(), optional: m.optional }).collect())
}

/// Checksums of paks seen since the launcher started: big ones take a few seconds.
static SEEN: Mutex<Option<HashMap<PathBuf, (u64, SystemTime, String)>>> = Mutex::new(None);

fn checksum(path: &Path) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let meta = std::fs::metadata(path).map_err(failed)?;
    let (size, changed) = (meta.len(), meta.modified().map_err(failed)?);
    if let Some((s, c, sum)) = SEEN.lock().unwrap().get_or_insert_default().get(path) {
        if (*s, *c) == (size, changed) {
            return Ok(sum.clone());
        }
    }
    let sum = mods::checksum(path)?;
    SEEN.lock().unwrap().get_or_insert_default().insert(path.to_path_buf(), (size, changed, sum.clone()));
    Ok(sum)
}

/// What the player has of these mods.
pub fn installed(mods_dir: &Path, wanted: &[Wanted]) -> Result<Vec<Installed>, String> {
    mods::installed(mods_dir, wanted.iter().map(|w| w.name.as_str()), checksum)
}

/// Why the player can't join, in the window's language; None: the mods are the server's.
pub fn complaint(mods_dir: &Path, wanted: &[Wanted], installed: &[Installed]) -> Option<String> {
    let problems = mods::problems(wanted, installed);
    if problems.is_empty() {
        return None;
    }
    let texts: Vec<String> = problems
        .iter()
        .map(|(name, problem)| match (problem, german()) {
            (Problem::Missing, false) => format!("{name} is missing ({name}_v1.pak)"),
            (Problem::Missing, true) => format!("{name} fehlt ({name}_v1.pak)"),
            (Problem::OtherVersion, false) => format!("{name} is another version than the server's"),
            (Problem::OtherVersion, true) => format!("{name} hat eine andere Version als auf dem Server"),
            (Problem::Loose, false) => format!("the folder {name} replaces files of the mod, remove it"),
            (Problem::Loose, true) => format!("der Ordner {name} ersetzt Dateien der Mod, entferne ihn"),
        })
        .collect();
    Some(match german() {
        false => format!("your mods don't match this server: {}. Folder: {}", texts.join("; "), mods_dir.display()),
        true => format!("deine Mods passen nicht zu diesem Server: {}. Ordner: {}", texts.join("; "), mods_dir.display()),
    })
}

/// The text of MP_Mods.toml for the paks in a Mods folder, and remarks for the host.
pub fn checksum_file(mods_dir: &Path) -> Result<(String, Vec<String>), String> {
    let mut text = String::from(
        "# Checksums of the mods on the host's PC, written by \"mp-launcher mods\" (each time anew).\n\
         # Copy this file into the server's data folder, next to MP_Map_*.lua and MP_Data_*.lua.\n\
         # The server only looks at the mods it needs. To let players with an older version of a mod\n\
         # in as well, add its checksum to the list: sha256 = [\"new\", \"old\"]\n",
    );
    let mut remarks = Vec::new();
    for (name, path) in mods::paks(mods_dir) {
        if name == MOD_NAME || name == EXPORT_MOD {
            continue;
        }
        let sum = checksum(&path)?;
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let _ = write!(text, "\n[mods.{name}]  # {file}\nsha256 = [\"{sum}\"]\n");
        remarks.push(format!("{name}: {sum}"));
        if mods::is_loose(mods_dir, &name) {
            remarks.push(format!("Warning: the folder {name} replaces files of its pak in your game; players must not have it."));
        }
    }
    if remarks.is_empty() {
        return Err(format!("no mods in {}", mods_dir.display()));
    }
    Ok((text, remarks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_and_a_player() {
        let dir = std::env::temp_dir().join(format!("mp_launcher_mods_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(checksum_file(&dir).is_err(), "no mods");
        for (f, content) in [("Tram_v1.pak", "abc"), ("SWS2_Multiplayer_v1.pak", "x"), ("SWS2_MultiplayerServerExport_v1.pak", "x")] {
            std::fs::write(dir.join(f), content).unwrap();
        }
        let (text, _) = checksum_file(&dir).unwrap();
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(text.contains(&format!("[mods.Tram]  # Tram_v1.pak\nsha256 = [\"{sum}\"]")) && !text.contains("[mods.SWS2"));

        let server = |sum: &str| wanted(&[ServerMod { name: "Tram".into(), sha256: vec![sum.into()], optional: false }]).unwrap();
        let say = |w: &[Wanted]| complaint(&dir, w, &installed(&dir, w).unwrap());
        assert_eq!(say(&server(sum)), None);
        assert!(say(&server(&"0".repeat(64))).unwrap().contains("another version"));
        // an update is noticed although the old checksum was kept
        std::fs::write(dir.join("Tram_v1.pak"), "abcd").unwrap();
        assert!(say(&server(sum)).unwrap().contains("another version"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(say(&server(sum)).unwrap().contains("Tram is missing"));
    }

    #[test]
    fn impossible_names() {
        for bad in [r"..\x", "a/b", "a:b", ""] {
            assert!(wanted(&[ServerMod { name: bad.into(), ..Default::default() }]).is_err(), "{bad}");
        }
    }
}
