//! The server's config file (TOML, default `mp-server.toml` in the working folder, else
//! in the data folder; `--config` names another). See `mp-server.example.toml`.
//!
//! ```toml
//! name = "My server"
//! map = "Berlin"               # missing: the only map the data folder has
//! password = "secret"          # empty or missing: open server
//! max_players = 16
//! max_players_per_address = 4  # from one address on the internet, 0: any number
//! afk_kick = 20                # min without any input until a player is removed, 0: never
//! web_map = true               # live map for browsers on the WebSocket port
//! min_mod_version = "0.9.1"    # turn down players with an older mod
//! check_map_mod = false        # let players with another version of the map's mod in
//! idle_takeover = 180          # s until the AI drives for a player who stands at a clear signal, 0: never
//!
//! # Repaints: for a composition a timetable asks for, the compositions spawned instead,
//! # with weights (a repaint mod's trainComposition, see the game's sample repaint mods).
//! # List the composition itself too to keep it in the mix.
//! [repaints."mods.UBahnSimBerlin_Gesamt.USB_H97_01_1x"]
//! "mods.UBahnSimBerlin_Gesamt.USB_H97_01_1x" = 3
//! "mods.MyRepaint.USB_H97_01_1x_SR" = 1
//! ```
//!
//! Command line options override name, map and max_players. The password is only read from
//! the file (a command line is visible to every user of the machine).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use mp_proto::version;

use crate::gamedata::GameData;
use crate::world::traffic::{Repaints, IDLE_TAKEOVER};

pub const DEFAULT_FILE: &str = "mp-server.toml";
/// s without any input until a player is removed (afk_kick)
pub const AFK_KICK: f64 = 20.0 * 60.0;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    pub name: Option<String>,
    /// the game's map name ("Berlin", "mods.<mod>.<map>"), its level name, or the name
    /// without the mod prefix
    pub map: Option<String>,
    pub password: Option<String>,
    pub max_players: Option<usize>,
    /// players from one address on the internet, 0: any number (default: 4)
    pub max_players_per_address: Option<usize>,
    /// minutes without any input until a player is removed; 0: never (default: 20)
    pub afk_kick: Option<u32>,
    /// serve the live map on the WebSocket port (default: no)
    pub web_map: bool,
    /// oldest mod that may join, if newer than the one the server needs anyway
    pub min_mod_version: Option<String>,
    /// turn down players whose map mod is not the one of the export (default: yes)
    pub check_map_mod: Option<bool>,
    /// seconds until the AI drives for a player who stands although the signal lets the
    /// train go; 0: never (default: 180)
    pub idle_takeover: Option<u32>,
    /// composition -> repaint composition -> weight
    pub repaints: BTreeMap<String, BTreeMap<String, f64>>,
}

impl FileConfig {
    pub fn parse(text: &str) -> Result<FileConfig, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    pub fn load(path: &Path) -> Result<FileConfig, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::parse(text.trim_start_matches('\u{feff}')).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The config file to use: `explicit` (must exist), else mp-server.toml in the working
    /// folder or the data folder, else none.
    pub fn find(explicit: Option<&Path>, data_dir: &Path) -> Result<Option<PathBuf>, String> {
        if let Some(p) = explicit {
            return if p.exists() { Ok(Some(p.to_path_buf())) } else { Err(format!("config file not found: {}", p.display())) };
        }
        Ok([PathBuf::from(DEFAULT_FILE), data_dir.join(DEFAULT_FILE)].into_iter().find(|p| p.exists()))
    }

    /// The password, if one is set (an empty one means none).
    pub fn password(&self) -> Option<String> {
        self.password.clone().filter(|p| !p.is_empty())
    }

    /// The oldest mod that may join: `min_mod_version`, but never older than the server needs.
    pub fn min_mod_version(&self) -> Result<String, String> {
        let built_in = version::MIN_MOD_VERSION;
        match self.min_mod_version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(built_in.into()),
            Some(v) if !version::is_version(v) => Err(format!("min_mod_version \"{v}\" is no version like \"0.9.1\"")),
            Some(v) if version::is_new_enough(v, built_in) => Ok(v.into()),
            Some(_) => Ok(built_in.into()),
        }
    }

    /// Seconds without any input until a player is removed, 0: never.
    pub fn afk_kick(&self) -> f64 {
        self.afk_kick.map_or(AFK_KICK, |minutes| f64::from(minutes) * 60.0)
    }

    /// Seconds an idle player's train may stand at a clear signal, 0: as long as they like.
    pub fn idle_takeover(&self) -> f64 {
        self.idle_takeover.map_or(IDLE_TAKEOVER, f64::from)
    }

    /// The repaint table for the traffic, and warnings about it. With game data, names it
    /// does not know and repaints of another length are reported (they still count: a
    /// repaint mod the host did not have at the export may be installed by the players).
    pub fn repaint_table(&self, data: Option<&GameData>) -> (Repaints, Vec<String>) {
        let mut table: Repaints = HashMap::new();
        let mut warnings = Vec::new();
        let used: HashSet<&str> = data
            .map(|d| d.timetables.values().flat_map(|t| t.compositions.iter().map(|(n, _)| n.as_str())).collect())
            .unwrap_or_default();
        for (base, variants) in &self.repaints {
            let mut items = Vec::new();
            for (name, &weight) in variants {
                if !(weight.is_finite() && weight > 0.0) {
                    warnings.push(format!("repaint {name} of {base}: weight {weight} ignored (must be > 0)"));
                    continue;
                }
                items.push((name.clone(), weight));
            }
            if items.is_empty() {
                warnings.push(format!("repaints of {base}: none with a weight > 0, the composition stays as it is"));
                continue;
            }
            if let Some(d) = data {
                if !used.contains(base.as_str()) {
                    warnings.push(format!("repaints of {base}: no timetable of this map uses that composition"));
                }
                let base_len = d.compositions.get(base).and_then(|c| c.length);
                for (name, _) in &items {
                    if name == base {
                        continue;
                    }
                    match d.compositions.get(name) {
                        None => warnings.push(format!(
                            "repaint {name} of {base} is not in the game data (export the map with the repaint mod \
                             installed); players without it get {base}"
                        )),
                        Some(c) => {
                            if let (Some(a), Some(b)) = (base_len, c.length) {
                                if (a - b).abs() > 1.0 {
                                    warnings.push(format!(
                                        "repaint {name} is {b:.1} m long, {base} {a:.1} m: trains may stop at the wrong place"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            table.insert(base.clone(), items);
        }
        (table, warnings)
    }

    /// One line for the log.
    pub fn describe_repaints(table: &Repaints) -> String {
        let mut names: Vec<&String> = table.keys().collect();
        names.sort();
        names
            .iter()
            .map(|base| {
                let items = &table[*base];
                let total: f64 = items.iter().map(|(_, w)| w).sum();
                let parts: Vec<String> = items
                    .iter()
                    .map(|(n, w)| format!("{} {:.0} %", if n == *base { "itself" } else { n.as_str() }, 100.0 * w / total))
                    .collect();
                format!("{base}: {}", parts.join(", "))
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_table() {
        let c = FileConfig::parse(
            r#"
name = "Test"
map = "Berlin"
password = ""
max_players = 4
web_map = true

[repaints."A3L92_2x"]
"A3L92_2x" = 3
"mods.R.A3L92_2x_Red" = 1
"mods.R.Zero" = 0

[repaints."HK_1x"]
"mods.R.Nothing" = -1
"#,
        )
        .unwrap();
        assert_eq!(c.name.as_deref(), Some("Test"));
        assert_eq!(c.map.as_deref(), Some("Berlin"));
        assert_eq!(c.password(), None);
        assert_eq!(c.max_players, Some(4));
        assert!(c.web_map && !FileConfig::default().web_map);
        assert_eq!(c.afk_kick(), AFK_KICK);
        assert_eq!(FileConfig::parse("afk_kick = 0").unwrap().afk_kick(), 0.0);
        assert_eq!(FileConfig::parse("afk_kick = 45").unwrap().afk_kick(), 2700.0);
        assert_eq!(c.idle_takeover(), IDLE_TAKEOVER);
        assert_eq!(FileConfig::parse("idle_takeover = 0").unwrap().idle_takeover(), 0.0);
        assert_eq!(FileConfig::parse("idle_takeover = 300").unwrap().idle_takeover(), 300.0);
        assert!(FileConfig::parse("idle_takeover = -1").is_err());
        let min = |text: &str| FileConfig::parse(text).unwrap().min_mod_version();
        assert_eq!(c.min_mod_version().as_deref(), Ok(version::MIN_MOD_VERSION));
        assert_eq!(min("min_mod_version = \"\"").as_deref(), Ok(version::MIN_MOD_VERSION));
        assert_eq!(min("min_mod_version = \"0.1\"").as_deref(), Ok(version::MIN_MOD_VERSION), "not below the server's own");
        assert_eq!(min("min_mod_version = \"99.1\"").as_deref(), Ok("99.1"));
        assert!(min("min_mod_version = \"newest\"").is_err());
        let (t, w) = c.repaint_table(None);
        assert_eq!(t.len(), 1);
        assert_eq!(t["A3L92_2x"], vec![("A3L92_2x".to_string(), 3.0), ("mods.R.A3L92_2x_Red".to_string(), 1.0)]);
        assert_eq!(w.len(), 3, "{w:?}"); // two bad weights, one composition without any
        assert!(FileConfig::describe_repaints(&t).contains("itself 75 %"));
        assert!(FileConfig::parse("nme = 1").is_err(), "unknown keys are errors");
        assert_eq!(FileConfig::parse("password = \"x\"").unwrap().password().as_deref(), Some("x"));
    }
}
