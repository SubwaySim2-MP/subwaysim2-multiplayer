//! Versions of the game mod, as in its mod.lua: numbers with dots ("0.9.0").

use std::cmp::Ordering;

/// The oldest mod this server works with. Raise it when a change in the mod's scripts is
/// needed although the protocol stays the same (a protocol change turns down older mods on
/// its own). A host can ask for a newer one with `min_mod_version` in mp-server.toml.
pub const MIN_MOD_VERSION: &str = "0.9.35";

/// The oldest mod for a server with `night_service`: older ones don't know the night trips.
pub const NIGHT_MOD_VERSION: &str = "0.9.36";

/// "0.9.10" -> [0, 9, 10]; None if it is no version. Zeros at the end don't count.
fn parse(version: &str) -> Option<Vec<u32>> {
    let mut parts = version
        .split('.')
        .map(|p| if p.bytes().all(|b| b.is_ascii_digit()) { p.parse().ok() } else { None })
        .collect::<Option<Vec<u32>>>()?;
    while parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts)
}

pub fn is_version(version: &str) -> bool {
    parse(version).is_some()
}

/// None if one of them is no version.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(parse(a)?.cmp(&parse(b)?))
}

/// May a mod of version `have` join a server that needs `min`? Not if it is no version.
pub fn is_new_enough(have: &str, min: &str) -> bool {
    compare(have, min).is_some_and(Ordering::is_ge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order() {
        assert!(is_new_enough("0.9.0", "0.9.0"));
        assert!(is_new_enough("0.9.10", "0.9.9"), "numbers, not text");
        assert!(is_new_enough("1.0", "0.9.9"));
        assert!(is_new_enough("0.9", "0.9.0") && is_new_enough("0.9.0.1", "0.9.0"));
        assert!(!is_new_enough("0.9.0", "0.9.0.1"));
        assert!(!is_new_enough("0.8.12", "0.9.0"));
        for bad in ["", "abc", "0.9.x", "0..9", "+1.0", "1.0-beta", "99999999999.0"] {
            assert!(!is_version(bad) && !is_new_enough(bad, "0.0"), "{bad:?}");
        }
    }

    /// mod.lua, the .uplugin and MP_Config.MOD_VERSION say the same, and this server
    /// takes that mod.
    #[test]
    fn matches_mod() {
        let mod_dir = std::env::var_os("MP_MOD_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mods/SWS2_Multiplayer")
        });
        // the text in quotes after `key` and its = or :
        let value = |file: &str, key: &str| -> String {
            let path = mod_dir.join(file);
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let rest = &text[text.find(key).unwrap_or_else(|| panic!("no {key} in {file}")) + key.len()..];
            let rest = rest.trim_start().trim_start_matches(['=', ':']).trim_start();
            rest.strip_prefix('"').and_then(|r| r.split('"').next()).unwrap().to_string()
        };
        let version = value("Lua/MP_Config.lua", "MP_Config.MOD_VERSION");
        assert_eq!(value("Lua/mod.lua", "version"), version, "mod.lua");
        assert_eq!(value("SWS2_Multiplayer.uplugin", "\"VersionName\""), version, ".uplugin");
        assert!(is_new_enough(&version, MIN_MOD_VERSION), "the server turns down this mod {version}");
        assert!(is_new_enough(&version, NIGHT_MOD_VERSION), "a server with night_service turns down this mod {version}");
    }
}
