//! The mod's Lua files as a server hands them to launchers, and their version.
//!
//! A server serves the mod version it was made for; a launcher installs exactly that set
//! into the game's Mods folder before starting the game, so game and server always match.
//! The version is a hash over the files (name and content), not the mod's version
//! number: any change counts.

use std::collections::BTreeMap;
use std::path::Path;

/// File name -> content. Only top-level `*.lua` files.
pub type ModFiles = BTreeMap<String, String>;

/// The folder name of the mod in `Documents/My Games/SubwaySim 2/Mods`.
pub const MOD_NAME: &str = "SWS2_Multiplayer";

/// 16 hex digits, FNV-1a 64 over the sorted files (name, 0, length, content).
pub fn version(files: &ModFiles) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (name, content) in files {
        feed(name.as_bytes());
        feed(&[0]);
        feed(&(content.len() as u64).to_le_bytes());
        feed(content.as_bytes());
    }
    format!("{h:016x}")
}

fn is_mod_file(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".lua")
}

/// The `*.lua` files of a folder (none if it does not exist).
pub fn read_dir(dir: &Path) -> std::io::Result<ModFiles> {
    let mut files = ModFiles::new();
    if !dir.is_dir() {
        return Ok(files);
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if entry.file_type()?.is_file() && is_mod_file(&name) {
            let bytes = std::fs::read(entry.path())?;
            let text = String::from_utf8(bytes)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{name} is not UTF-8")))?;
            files.insert(name, text);
        }
    }
    Ok(files)
}

/// Make `dir` hold exactly `files` as its Lua files: write what differs, delete other
/// `*.lua` files. Returns the number of files written or deleted.
pub fn install(dir: &Path, files: &ModFiles) -> std::io::Result<usize> {
    std::fs::create_dir_all(dir)?;
    let old = read_dir(dir)?;
    let mut changed = 0;
    for (name, content) in files {
        if name.contains(['/', '\\']) || name.contains("..") || !is_mod_file(name) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("bad file name {name:?}")));
        }
        if old.get(name) != Some(content) {
            std::fs::write(dir.join(name), content)?;
            changed += 1;
        }
    }
    for name in old.keys() {
        if !files.contains_key(name) {
            std::fs::remove_file(dir.join(name))?;
            changed += 1;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_install() {
        let mut files = ModFiles::new();
        files.insert("a.lua".into(), "x = 1".into());
        files.insert("mod.lua".into(), "return {}".into());
        let v = version(&files);
        assert_eq!(v.len(), 16);
        let mut other = files.clone();
        other.insert("a.lua".into(), "x = 2".into());
        assert_ne!(version(&other), v);

        let dir = std::env::temp_dir().join(format!("mp_modfiles_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.lua"), "gone").unwrap();
        std::fs::write(dir.join("notes.txt"), "kept").unwrap();
        assert_eq!(install(&dir, &files).unwrap(), 3);
        assert_eq!(version(&read_dir(&dir).unwrap()), v);
        assert!(dir.join("notes.txt").exists());
        assert_eq!(install(&dir, &files).unwrap(), 0);
        let mut bad = ModFiles::new();
        bad.insert("../x.lua".into(), String::new());
        assert!(install(&dir, &bad).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
