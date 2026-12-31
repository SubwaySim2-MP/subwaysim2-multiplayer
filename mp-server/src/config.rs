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
//! trusted_proxies = ["127.0.0.1", "172.18.0.0/16"]  # reverse proxies whose X-Forwarded-For counts
//! min_mod_version = "0.9.1"    # turn down players with an older mod
//! check_map = false            # let players with another version of the map in
//! required_mods = ["X"]        # mods players need besides those the server finds out itself (mods.rs)
//! optional_mods = ["Y"]        # mods of repaints that players may do without
//! idle_takeover = 180          # s until the AI drives for a player who stands at a clear signal, 0: never
//! idle_take_back = 90          # s until the server takes the train back if that doesn't help, 0: never
//! wrong_way_take_back = 60     # s until it takes a train back that is not on its route, 0: never
//! slow_take_back = 300         # s a player may lose by driving slowly until it does the same, 0: any
//! strikes = 3                  # held up trains until a player has to wait for the next one, 0: never
//! strike_pause = 10            # min they wait
//! driving_offences = 3         # speeding, red signals, wrong cab: this often and a player is removed, 0: never
//! speed_tolerance = 10         # km/h over the limit that is no speeding, 0: any speed is fine
//! kick_pause = 10              # min a player removed for that can't join
//! keep_apart = true            # players' trains can't be driven into others
//! night_service = ["U1", "U2"] # these lines also run at night before weekdays, true: all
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
use std::time::Duration;

use serde::Deserialize;

use mp_proto::version;

use crate::gamedata::{GameData, NightService};
use crate::moderation::Rules;
use crate::proxy::TrustedProxies;
use crate::world::fmt_g;
use crate::world::traffic::{Repaints, Traffic, IDLE_GRACE, IDLE_TAKEOVER, SPEED_TOLERANCE, SLOW_TIME, STRAY_TIME};

pub const DEFAULT_FILE: &str = "mp-server.toml";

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
    /// addresses and networks of reverse proxies whose `X-Forwarded-For` counts (default: none)
    pub trusted_proxies: Vec<String>,
    /// oldest mod that may join, if newer than the one the server needs anyway
    pub min_mod_version: Option<String>,
    /// turn down players whose map is not the one of the export (default: yes)
    #[serde(alias = "check_map_mod")]
    pub check_map: Option<bool>,
    /// mods players need, besides those of the map, the timetables and the repaints
    pub required_mods: Vec<String>,
    /// mods of repaints: who doesn't have them sees the original trains
    pub optional_mods: Vec<String>,
    /// seconds until the AI drives for a player who stands although the signal lets the
    /// train go; 0: never (default: 180)
    pub idle_takeover: Option<u32>,
    /// seconds the AI then has to get on until the server takes the train back; 0: never
    /// (default: 90)
    pub idle_take_back: Option<u32>,
    /// seconds a player has to come back from where the train has no way until the server
    /// takes it back; 0: never (default: 60)
    pub wrong_way_take_back: Option<u32>,
    /// seconds a player may lose by driving slowly until the server takes the train back (0: any)
    pub slow_take_back: Option<u32>,
    /// trains a player may hold up within half an hour until they have to wait for the next
    /// one; 0: any number (default: 3)
    pub strikes: Option<usize>,
    /// minutes they wait (default: 10)
    pub strike_pause: Option<u32>,
    /// speeding, passed red signals and driving from the wrong cab within half an hour until a
    /// player is removed; 0: none of them count (default: 3)
    pub driving_offences: Option<usize>,
    /// km/h over the limit that is no speeding yet; 0: any speed is fine (default: 10)
    pub speed_tolerance: Option<u32>,
    /// minutes a player removed for that can't join; 0: may at once (default: 10)
    pub kick_pause: Option<u32>,
    /// players' trains can't be driven into others, or back more than 50 m (default: yes)
    pub keep_apart: Option<bool>,
    /// lines that run Saturday's night trips before weekdays too, or true for all (default: no)
    pub night_service: NightService,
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

    pub fn trusted_proxies(&self) -> Result<TrustedProxies, String> {
        TrustedProxies::parse(&self.trusted_proxies)
    }

    /// The oldest mod that may join: `min_mod_version`, but never older than the server needs.
    pub fn min_mod_version(&self) -> Result<String, String> {
        let built_in = if self.night_service.is_on() { version::NIGHT_MOD_VERSION } else { version::MIN_MOD_VERSION };
        match self.min_mod_version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(built_in.into()),
            Some(v) if !version::is_version(v) => Err(format!("min_mod_version \"{v}\" is no version like \"0.9.1\"")),
            Some(v) if version::is_new_enough(v, built_in) => Ok(v.into()),
            Some(_) => Ok(built_in.into()),
        }
    }

    /// What the server does about players who disturb others.
    pub fn rules(&self) -> Rules {
        let d = Rules::default();
        Rules {
            max_players_per_address: self.max_players_per_address.unwrap_or(d.max_players_per_address),
            afk_kick: self.afk_kick.map_or(d.afk_kick, |minutes| f64::from(minutes) * 60.0),
            strikes: self.strikes.unwrap_or(d.strikes),
            strike_pause: self.strike_pause.map_or(d.strike_pause, |minutes| Duration::from_secs(u64::from(minutes) * 60)),
            driving_offences: self.driving_offences.unwrap_or(d.driving_offences),
            kick_pause: self.kick_pause.map_or(d.kick_pause, |minutes| Duration::from_secs(u64::from(minutes) * 60)),
        }
    }

    /// The same for the trains they drive.
    pub fn apply_to_traffic(&self, traffic: &mut Traffic) {
        traffic.idle_takeover = self.idle_takeover.map_or(IDLE_TAKEOVER, f64::from);
        traffic.idle_take_back = self.idle_take_back.map_or(IDLE_GRACE, f64::from);
        traffic.wrong_way_take_back = self.wrong_way_take_back.map_or(STRAY_TIME, f64::from);
        traffic.slow_take_back = self.slow_take_back.map_or(SLOW_TIME, f64::from);
        traffic.watch_driving = self.rules().driving_offences > 0;
        traffic.speed_tolerance = self.speed_tolerance.map_or(SPEED_TOLERANCE, f64::from);
        traffic.keep_apart = self.keep_apart.unwrap_or(true);
    }

    /// The rules for the log, one line each.
    pub fn describe_rules(rules: &Rules, traffic: Option<&Traffic>) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(t) = traffic {
            lines.push(match (t.idle_takeover, t.idle_take_back) {
                (s, _) if s <= 0.0 => "Idle players: may stand as long as they like (idle_takeover = 0)".to_string(),
                (s, back) => format!(
                    "Idle players: the AI drives after {} s at a clear signal, the train is {}",
                    fmt_g(s),
                    if back > 0.0 { format!("taken back after another {} s", fmt_g(back)) } else { "not taken back (idle_take_back = 0)".into() }
                ),
            });
            lines.push(match t.wrong_way_take_back {
                s if s > 0.0 => format!("Wrong ways: the train is taken back after {} s", fmt_g(s)),
                _ => "Wrong ways: the train is not taken back (wrong_way_take_back = 0)".to_string(),
            });
            lines.push(match t.slow_take_back {
                s if s > 0.0 => format!("Slow driving: the train is taken back once it lost {} s that way", fmt_g(s)),
                _ => "Slow driving: the train is not taken back (slow_take_back = 0)".to_string(),
            });
            if !t.keep_apart {
                lines.push("Players can drive into other trains (keep_apart = false)".to_string());
            }
            lines.push(match (rules.strikes, rules.strike_pause.as_secs() / 60) {
                (0, _) | (_, 0) => "Holding up others: no wait for the next train".to_string(),
                (n, pause) => format!("Holding up others: {n} times in half an hour, then {pause} min without a train"),
            });
            lines.push(match rules.driving_offences {
                0 => "Reckless driving: not watched (driving_offences = 0)".to_string(),
                n => format!(
                    "Reckless driving ({}, red signals, wrong cab): removed at {n} offences in half an hour, can join again {}",
                    if t.speed_tolerance > 0.0 { format!("more than {} km/h too fast", fmt_g(t.speed_tolerance)) } else { "any speed is fine".into() },
                    match rules.kick_pause.as_secs() / 60 {
                        0 => "at once".to_string(),
                        pause => format!("after {pause} min"),
                    }
                ),
            });
        }
        lines.push(match rules.afk_kick {
            s if s > 0.0 => format!("Absent players: removed after {} min without input", fmt_g(s / 60.0)),
            _ => "Absent players: may stay as long as they like (afk_kick = 0)".to_string(),
        });
        lines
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
    fn rules() {
        let r = FileConfig::default().rules();
        assert_eq!((r.max_players_per_address, r.afk_kick, r.strikes, r.strike_pause.as_secs()), (4, 1200.0, 3, 600));
        let off = "max_players_per_address = 0\nafk_kick = 0\nstrikes = 0\nstrike_pause = 0";
        let r = FileConfig::parse(off).unwrap().rules();
        assert_eq!((r.max_players_per_address, r.afk_kick, r.strikes, r.strike_pause.as_secs()), (0, 0.0, 0, 0));
        let r = FileConfig::parse("afk_kick = 45\nstrikes = 5\nstrike_pause = 2").unwrap().rules();
        assert_eq!((r.afk_kick, r.strikes, r.strike_pause.as_secs()), (2700.0, 5, 120));
        assert!(FileConfig::describe_rules(&r, None).contains(&"Absent players: removed after 45 min without input".to_string()));
        // what is in the example file is what counts without one
        let example = include_str!("../../mp-server.example.toml");
        let line = |key: &str| {
            let start = format!("# {key} = ");
            let value = example.lines().find_map(|l| l.strip_prefix(start.as_str())).unwrap_or_else(|| panic!("{key} is not in the example"));
            format!("{key} = {value}\n")
        };
        let keys = ["max_players_per_address", "afk_kick", "strikes", "strike_pause", "idle_takeover", "idle_take_back", "wrong_way_take_back", "slow_take_back", "keep_apart",
            "driving_offences", "speed_tolerance", "kick_pause"];
        let c = FileConfig::parse(&keys.map(line).concat()).unwrap();
        assert_eq!(format!("{:?}", c.rules()), format!("{:?}", Rules::default()));
        assert_eq!(c.speed_tolerance, Some(SPEED_TOLERANCE as u32));
        let r = FileConfig::parse("driving_offences = 0\nkick_pause = 0").unwrap().rules();
        assert_eq!((r.driving_offences, r.kick_pause.as_secs()), (0, 0));
        assert!(FileConfig::parse(&line("trusted_proxies")).unwrap().trusted_proxies().unwrap().is_empty());
        assert_eq!(
            (c.idle_takeover, c.idle_take_back, c.wrong_way_take_back, c.slow_take_back, c.keep_apart),
            (Some(IDLE_TAKEOVER as u32), Some(IDLE_GRACE as u32), Some(STRAY_TIME as u32), Some(SLOW_TIME as u32), Some(true))
        );
    }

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
        assert!(FileConfig::parse("idle_takeover = -1").is_err());
        let min = |text: &str| FileConfig::parse(text).unwrap().min_mod_version();
        assert_eq!(FileConfig::parse("check_map_mod = false").unwrap().check_map, Some(false), "its name before 2026-12-31");
        assert_eq!(c.min_mod_version().as_deref(), Ok(version::MIN_MOD_VERSION));
        assert_eq!(min("min_mod_version = \"\"").as_deref(), Ok(version::MIN_MOD_VERSION));
        assert_eq!(min("min_mod_version = \"0.1\"").as_deref(), Ok(version::MIN_MOD_VERSION), "not below the server's own");
        assert_eq!(min("min_mod_version = \"99.1\"").as_deref(), Ok("99.1"));
        assert!(min("min_mod_version = \"newest\"").is_err());
        assert_eq!(min("night_service = [\"U1\"]").as_deref(), Ok(version::NIGHT_MOD_VERSION), "older mods don't know night trips");
        assert!(c.trusted_proxies().unwrap().is_empty(), "nobody, unless the config names them");
        let proxies = |text: &str| FileConfig::parse(text).unwrap().trusted_proxies();
        assert_eq!(proxies("trusted_proxies = [\"127.0.0.1\", \"fd00::/8\"]").unwrap().to_string(), "127.0.0.1, fd00::/8");
        assert!(proxies("trusted_proxies = [\"caddy\"]").unwrap_err().contains("\"caddy\""));
        assert!(FileConfig::parse("trusted_proxies = \"127.0.0.1\"").is_err(), "a list");
        let (t, w) = c.repaint_table(None);
        assert_eq!(t.len(), 1);
        assert_eq!(t["A3L92_2x"], vec![("A3L92_2x".to_string(), 3.0), ("mods.R.A3L92_2x_Red".to_string(), 1.0)]);
        assert_eq!(w.len(), 3, "{w:?}"); // two bad weights, one composition without any
        assert!(FileConfig::describe_repaints(&t).contains("itself 75 %"));
        assert!(FileConfig::parse("nme = 1").is_err(), "unknown keys are errors");
        assert_eq!(FileConfig::parse("password = \"x\"").unwrap().password().as_deref(), Some("x"));
    }
}
