//! Mods in the game's Mods folder, and what tells whether two players have the same version:
//! the SHA-256 of the pak. The version in a mod's mod.lua says little, authors rarely change it.
//!
//! A server names the mods it needs in its `{"type": "info"}` answer (`Wanted`). Whoever
//! connects says what it has, as a text message after the login and before any game datagram:
//!   client -> {"type": "mods", "mods": [{"name": "...", "sha256": "...", "loose": false}]}
//!   server -> {"type": "mods", "ok": true}  or  {"type": "mods", "ok": false, "error": "..."}
//!
//! It finds wrong versions, it is no cheat protection: a changed client can send anything.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The longest name of a mod.
const MAX_NAME: usize = 64;
/// How a mod's pak has to end. The number is the version of the pak format, not of the mod: the
/// game loads only paks of a version it supports (UPakLoader::IsPakVersionSupported), and none
/// without a number (the SDK's BuildMod.bat says so). As of 2026-12 that is 1.
const PAK_ENDING: &str = "_v1.pak";

/// Can a mod have this name: letters, digits, `_` and `-`? It is the name of its folder and pak.
pub fn is_mod_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A SHA-256 as 64 hex digits?
pub fn is_checksum(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The mod a pak file belongs to: `Name_v1.pak`. None for files the game doesn't load, such as
/// `Name.pak` or `Name_v1.pak.disabled`.
pub fn mod_of_pak(file: &str) -> Option<&str> {
    file.strip_suffix(PAK_ENDING).filter(|name| is_mod_name(name))
}

/// A mod as a PC has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    /// of its pak; None: there is only a folder
    pub sha256: Option<String>,
    /// Lua files in a folder of its name, which replace those of the pak
    pub loose: bool,
}

/// A mod a server needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub name: String,
    /// any of these will do
    pub sha256: Vec<String>,
    /// players may do without it, but not have another version
    pub optional: bool,
}

/// What is wrong with a player's mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Missing,
    OtherVersion,
    Loose,
}

impl Wanted {
    pub fn check(&self, installed: Option<&Installed>) -> Option<Problem> {
        if installed.is_some_and(|i| i.loose) {
            return Some(Problem::Loose);
        }
        match installed.and_then(|i| i.sha256.as_ref()) {
            Some(sum) if self.sha256.iter().any(|s| s.eq_ignore_ascii_case(sum)) => None,
            Some(_) => Some(Problem::OtherVersion),
            None if self.optional => None,
            None => Some(Problem::Missing),
        }
    }
}

/// The mods that are missing or not the server's.
pub fn problems<'a>(wanted: &'a [Wanted], installed: &[Installed]) -> Vec<(&'a str, Problem)> {
    let of = |w: &Wanted| installed.iter().find(|i| i.name == w.name);
    wanted.iter().filter_map(|w| Some((w.name.as_str(), w.check(of(w))?))).collect()
}

/// The paks in a Mods folder with the names of their mods, sorted.
pub fn paks(mods_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(mods_dir) else { return vec![] };
    let mut out: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .filter_map(|e| Some((mod_of_pak(&e.file_name().to_string_lossy())?.to_string(), e.path())))
        .collect();
    out.sort();
    out
}

/// Do Lua files in a folder replace those of the mod's pak?
pub fn is_loose(mods_dir: &Path, name: &str) -> bool {
    is_mod_name(name) && mods_dir.join(name).join("mod.lua").is_file()
}

/// The SHA-256 of a file (about 1 s per GB).
pub fn checksum(path: &Path) -> Result<String, String> {
    hash(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn hash(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => hash.update(&buffer[..n]),
        }
    }
}

/// These mods as they are in the Mods folder; those that aren't there are left out.
/// `checksum`: `checksum` below, or one that remembers.
pub fn installed<'a>(
    mods_dir: &Path,
    names: impl IntoIterator<Item = &'a str>,
    checksum: impl Fn(&Path) -> Result<String, String>,
) -> Result<Vec<Installed>, String> {
    let paks = paks(mods_dir);
    let mut out = Vec::new();
    for name in names {
        let pak = paks.iter().find(|(n, _)| n == name);
        let sha256 = pak.map(|(_, path)| checksum(path)).transpose()?;
        let loose = is_loose(mods_dir, name);
        if loose || sha256.is_some() {
            out.push(Installed { name: name.to_string(), sha256, loose });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for good in ["UBahnSimBerlin_Gesamt", "a", "Mod-2"] {
            assert!(is_mod_name(good), "{good}");
        }
        let long = "x".repeat(65);
        for bad in ["", r"..\x", "a/b", ".", "..", "a b", "a:b", "a.b", "ä", "a\0", &long] {
            assert!(!is_mod_name(bad), "{bad}");
            assert!(!is_loose(Path::new("."), bad));
        }
    }

    #[test]
    fn names_of_paks() {
        for (file, name) in [
            ("Tram_v1.pak", Some("Tram")),
            ("Tram_v2.pak", None),
            ("Tram.pak", None),
            ("Tram-Windows.pak", None),
            ("_v1.pak", None),
            ("Tram_Extra_v1.pak", Some("Tram_Extra")),
            ("Tram_v1.pak.disabled", None),
            ("Tram_v1 (1).pak", None),
            ("Tram", None),
        ] {
            assert_eq!(mod_of_pak(file), name, "{file}");
        }
    }

    #[test]
    fn versions() {
        let (a, b, c) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let has = |sum: &String, loose| Installed { name: "Tram".into(), sha256: Some(sum.clone()), loose };
        let mut w = Wanted { name: "Tram".into(), sha256: vec![a.clone(), b.clone()], optional: false };
        assert_eq!(w.check(Some(&has(&a, false))), None);
        assert_eq!(w.check(Some(&has(&b.to_uppercase(), false))), None, "during an update two versions may do");
        assert_eq!(w.check(Some(&has(&c, false))), Some(Problem::OtherVersion));
        assert_eq!(w.check(Some(&has(&a, true))), Some(Problem::Loose));
        assert_eq!(w.check(None), Some(Problem::Missing));
        assert_eq!(problems(&[w.clone()], &[]), [("Tram", Problem::Missing)]);
        w.optional = true;
        assert_eq!(w.check(None), None);
        assert_eq!(w.check(Some(&has(&c, false))), Some(Problem::OtherVersion), "optional, but not another version");
    }

    #[test]
    fn a_mods_folder() {
        let dir = std::env::temp_dir().join(format!("mp_proto_mods_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Loose")).unwrap();
        std::fs::write(dir.join("Loose").join("mod.lua"), b"").unwrap();
        std::fs::write(dir.join("Tram_v1.pak"), b"abc").unwrap();
        std::fs::write(dir.join("Tram_Extra_v1.pak"), b"").unwrap();
        let found = installed(&dir, ["Tram", "Loose", "Nowhere"], checksum).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found.len(), 2);
        // FIPS 180-2, "abc"
        assert_eq!(found[0].sha256.as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        assert!(!found[0].loose && found[1].loose && found[1].sha256.is_none());
    }
}
