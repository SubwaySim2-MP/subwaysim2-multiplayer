//! Start the dedicated multiplayer server.
//!
//!   mp-server [--config mp-server.toml] [--name "My server"] [--port 47820] [--map NAME]
//!             [--data-dir data] [--map-file MP_Map_<map>.lua] [--data-file MP_Data_<map>.lua]
//!
//! Any map works (base game, DLC or mod). --map takes the game's map name ("Berlin",
//! "Hamburg", "mods.<mod>.<map>") or just "<map>"; without it the server runs the map it
//! has game data for, if there is only one.
//!
//! The map's data comes from two files the SWS2_MultiplayerServerExport mod writes in the
//! game (Ctrl+Shift+E in a Sandbox game on the map): MP_Map_<map>.lua (track network)
//! and MP_Data_<map>.lua (stations, timetables, day plans, interlockings). The server
//! finds them in the data folder or in Documents/My Games/SubwaySim 2. On a Linux host,
//! copy both into the data folder: the server needs no game files. (MP_Data_<map>.json
//! works too.)
//!
//! The config file (default mp-server.toml in the working folder or the data folder; see
//! mp-server.example.toml) sets the name, the map, the password, max players and
//! repaints. Command line options override name, map and max players.
//!
//! Players join with mp-launcher, which connects to the WebSocket port. In the mod's
//! developer mode (MP_Dev.lua) the game also finds servers on the LAN over UDP with
//! Ctrl+Shift+J; mp-relay does the same for a server elsewhere.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use chrono::{Datelike, Local, Timelike};
use clap::Parser;

use mp_proto::version;
use mp_server::config::FileConfig;
use mp_server::gamedata::{GameData, NightService};
use mp_server::mapcheck::MapCheck;
use mp_server::mods;
use mp_server::mapdata::MapData;
use mp_server::proxy::TrustedProxies;
use mp_server::server::{log, serve, Config};
use mp_server::world::{fmt_g, weather_names, weather_preset, World};
use mp_server::{dates, maps};

#[derive(Parser, Debug)]
#[command(version, about = "SWS2_Multiplayer dedicated server")]
struct Args {
    /// config file (default: mp-server.toml in the working folder or the data folder)
    #[arg(long)]
    config: Option<PathBuf>,
    /// server name (default: from the config file, else "SubwaySim 2 Multiplayer")
    #[arg(long)]
    name: Option<String>,
    /// port: UDP (the game on the LAN) and TCP (launcher, mp-relay, live map)
    #[arg(long, default_value_t = 47820)]
    port: u16,
    /// another TCP port than --port; 0: none, only for games on the LAN
    #[arg(long)]
    ws_port: Option<u16>,
    #[arg(long, default_value = "0.0.0.0")]
    bind: String,
    /// (default: from the config file, else 16)
    #[arg(long)]
    max_players: Option<usize>,
    /// map name as the game reports it (g_scenario.mapName), or without the 'mods.<mod>.'
    /// prefix (default: from the config file, else the only map with game data)
    #[arg(long)]
    map: Option<String>,
    /// folder with MP_Map_<map>.lua and MP_Data_<map>.lua (also searched: My Games)
    #[arg(long, default_value = "data")]
    data_dir: PathBuf,
    /// map export file (default: MP_Map_<map>.lua in the data folder or My Games)
    #[arg(long)]
    map_file: Option<PathBuf>,
    /// game data file (default: MP_Data_<map>.json or .lua in the data folder or My Games)
    #[arg(long)]
    data_file: Option<PathBuf>,
    /// world date YYYY-MM-DD (default: today)
    #[arg(long, default_value = "")]
    date: String,
    /// world time HH:MM (default: now)
    #[arg(long, default_value = "")]
    time: String,
    /// simulated seconds per real second
    #[arg(long, default_value_t = 1.0)]
    timescale: f64,
    /// AI lines: 1 always-lines only ... 3 all, 4 off
    #[arg(long, default_value_t = 3)]
    density: i64,
    /// weather preset (name or number)
    #[arg(long, default_value = "PartlyCloudy")]
    weather: String,
    /// live map for browsers on the WebSocket port (or web_map = true in the config file)
    #[arg(long)]
    web_map: bool,
    /// reverse proxies whose X-Forwarded-For counts, as addresses or networks with commas between
    /// them (default: from the config file, else none)
    #[arg(long, value_name = "LIST")]
    trusted_proxies: Option<String>,
    /// no world simulation (chat only)
    #[arg(long)]
    no_traffic: bool,
}

fn load_map(map_name: &str, args: &Args) -> Result<Option<MapData>, String> {
    let path = match &args.map_file {
        Some(p) => {
            if !p.exists() {
                return Err(format!("map file not found: {}", p.display()));
            }
            p.clone()
        }
        None if map_name.is_empty() => {
            log("No map given (--map / --map-file): running without track data.");
            return Ok(None);
        }
        None => match maps::find_export(map_name, &args.data_dir) {
            Some(p) => p,
            None => {
                log(format!(
                    "No map export {} in {} or the game's My Games folder: running without track data.",
                    maps::export_file_name(map_name),
                    args.data_dir.display()
                ));
                return Ok(None);
            }
        },
    };
    let data = MapData::load(&path)?;
    log(format!("Loaded {}", path.display()));
    log(format!("  {}", data.summary()));
    let problems = data.validate();
    if !problems.is_empty() {
        log(format!("  {} problems, first ones:", problems.len()));
        for line in problems.iter().take(10) {
            log(format!("    {line}"));
        }
    }
    Ok(Some(data))
}

fn load_game_data(map_name: &str, args: &Args, map: Option<&MapData>) -> Result<Option<GameData>, String> {
    let path = match &args.data_file {
        Some(p) => {
            if !p.exists() {
                return Err(format!("game data file not found: {}", p.display()));
            }
            p.clone()
        }
        None if map_name.is_empty() => return Ok(None),
        None => match maps::find_data(map_name, &args.data_dir) {
            Some(p) => p,
            None => {
                log(format!(
                    "No game data {} in {} or the game's My Games folder: export the map in the game \
                     (SWS2_MultiplayerServerExport mod, Ctrl+Shift+E in a Sandbox game)",
                    maps::data_file_names(map_name)[1],
                    args.data_dir.display()
                ));
                return Ok(None);
            }
        },
    };
    let data = GameData::load(&path)?;
    log(format!("Loaded {} (imported {})", path.display(), data.imported_at));
    log(format!("  {}", data.summary()));
    if data.composition_draws.is_none() {
        log("  No car numbers in this file: every player's game draws its own. Export the map again \
             (SWS2_MultiplayerServerExport 0.9.2 or newer) to have them alike for everyone");
    }
    if let Some((first, last)) = data.calendar_range() {
        log(format!(
            "  {} dated day plans ({} days from {} to {} with timetables of their own; other dates run their weekday plan)",
            data.dated_plans.len(),
            data.calendar.iter().filter(|&&k| k != 0).count(),
            dates::iso(first),
            dates::iso(last)
        ));
    }
    if let Some((kind, name)) = &data.map_plugin {
        log(format!("  map from {kind} {name}: players need it installed"));
    }
    if !data.unknown_settings.is_empty() {
        log("  This map has settings the server doesn't know: trains or signals may differ from the game's there. Look for a newer server");
        for line in &data.unknown_settings {
            log(format!("    {line}"));
        }
    }
    let problems = data.validate(map);
    if !problems.is_empty() {
        log(format!("  {} problems with the map export, first ones:", problems.len()));
        for line in problems.iter().take(10) {
            log(format!("    {line}"));
        }
    }
    Ok(Some(data))
}

/// The lines `night_service` adds trips of, for the log. Tried on the Monday after the start.
fn describe_night(game: &GameData, day: i64) -> Vec<String> {
    let mut lines = Vec::new();
    if !game.night_service.is_on() {
        return lines;
    }
    let monday = day + (2 - dates::lua_wday(day)).rem_euclid(7);
    let mut running: Vec<String> = game.night_trips(monday).iter().filter(|t| !t.is_service_run).map(|t| t.line.clone()).collect();
    running.sort();
    running.dedup();
    if let NightService::Lines(wanted) = &game.night_service {
        for line in wanted.iter().filter(|w| !running.iter().any(|l| l.eq_ignore_ascii_case(w))) {
            lines.push(format!("  config: night_service: no night trips for line {line} (not on this map, or not on Saturday nights)"));
        }
    }
    lines.push(match running.is_empty() {
        true => "Night service before weekdays: no line of this map has trips for it".to_string(),
        false => format!("Night service before weekdays: {} (players need mod {} or newer)", running.join(", "), version::NIGHT_MOD_VERSION),
    });
    lines
}

fn start_time(args: &Args) -> Result<(i64, f64), String> {
    let now = Local::now();
    let day = if args.date.is_empty() {
        dates::days_from_civil(now.year() as i64, now.month(), now.day())
    } else {
        dates::parse_iso(&args.date).ok_or_else(|| format!("--date {:?}: expected YYYY-MM-DD", args.date))?
    };
    let minute = if args.time.is_empty() {
        now.hour() as f64 * 60.0 + now.minute() as f64 + now.second() as f64 / 60.0
    } else {
        let (h, m) = args.time.split_once(':').ok_or_else(|| format!("--time {:?}: expected HH:MM", args.time))?;
        let h: f64 = h.trim().parse().map_err(|_| format!("--time {:?}: expected HH:MM", args.time))?;
        let m: f64 = m.trim().parse().map_err(|_| format!("--time {:?}: expected HH:MM", args.time))?;
        h * 60.0 + m
    };
    Ok((day, minute))
}

async fn main_async(args: Args) -> Result<(), String> {
    let file = match FileConfig::find(args.config.as_deref(), &args.data_dir)? {
        Some(path) => {
            let c = FileConfig::load(&path)?;
            log(format!("Config: {}", path.display()));
            c
        }
        None => {
            log(format!(
                "No config file ({} in the working or data folder, or --config): defaults",
                mp_server::config::DEFAULT_FILE
            ));
            FileConfig::default()
        }
    };
    let trusted_proxies = match &args.trusted_proxies {
        Some(list) => TrustedProxies::parse(&list.split(',').collect::<Vec<_>>())?,
        None => file.trusted_proxies()?,
    };
    let weather = weather_preset(&args.weather)
        .ok_or_else(|| format!("unknown weather {:?}; one of {}", args.weather, weather_names()))?;
    let wanted = args.map.clone().or_else(|| file.map.clone()).unwrap_or_default();
    let mut map_name = wanted.clone();
    if args.map_file.is_none() || !wanted.is_empty() {
        map_name = maps::resolve(&wanted, &args.data_dir)?;
    }
    let map = load_map(&map_name, &args)?;
    if map_name.is_empty() {
        map_name = map.as_ref().map(|m| m.map_name.clone()).unwrap_or_default();
    }
    let game = load_game_data(&map_name, &args, map.as_ref())?;

    let (repaints, warnings) = file.repaint_table(game.as_ref());
    for w in &warnings {
        log(format!("  config: {w}"));
    }
    if !repaints.is_empty() {
        log(format!("Repaints: {}", FileConfig::describe_repaints(&repaints)));
    }

    let map_check = match (&map, &game) {
        (Some(map), Some(game)) => Some(MapCheck::new(&map_name, map, game, file.check_map.unwrap_or(true))),
        _ => None,
    };
    if let Some(c) = &map_check {
        log(format!(
            "{}: {} (timetables {}, track {}, {:.1} m, signals {})",
            match (&c.mod_name, &c.game_version) {
                (Some(name), _) => format!("Map mod {name}"),
                (None, Some(build)) => format!("Map {map_name}, exported with game {build}"),
                (None, None) => format!("Map {map_name}, exported with an unknown game version"),
            },
            if c.enforce { "players need the same version" } else { "other versions may join (check_map = false)" },
            c.timetables,
            c.segments,
            c.track_length,
            c.signals
        ));
    }

    let sums = mods::load(&args.data_dir)?;
    let (wanted_mods, notes) = mods::wanted(&sums.as_ref().map(|s| s.1.clone()).unwrap_or_default(), &map_name, game.as_ref(), &file);
    for line in notes {
        log(line);
    }
    if let Some((path, _)) = sums.filter(|_| !wanted_mods.is_empty()) {
        let names: Vec<String> = wanted_mods.iter().map(|w| format!("{}{}", w.name, if w.optional { " (optional)" } else { "" })).collect();
        log(format!("Players need the same version of these mods: {} (checksums in {})", names.join(", "), path.display()));
    }

    let world = match (map, game) {
        (Some(map), Some(mut game)) if !args.no_traffic => {
            let (day, minute) = start_time(&args)?;
            let off_map = game.mark_off_map(&map);
            game.night_service = file.night_service.clone();
            for line in describe_night(&game, day) {
                log(line);
            }
            let world = World::new(
                Arc::new(map),
                Arc::new(game),
                off_map,
                day,
                minute,
                args.timescale.clamp(0.0, 60.0),
                args.density,
                weather,
            );
            log(format!("World starts {} at x{}", world.clock(), fmt_g(world.clock().timescale)));
            let mut world = world;
            world.traffic.repaints = repaints;
            file.apply_to_traffic(&mut world.traffic);
            Some(world)
        }
        _ => {
            log("No world simulation (needs the map export and the game data).");
            None
        }
    };
    let cfg = Config {
        name: args.name.clone().or_else(|| file.name.clone()).unwrap_or_else(|| "SubwaySim 2 Multiplayer".into()),
        bind: args.bind.clone(),
        port: args.port,
        ws_port: args.ws_port.unwrap_or(args.port),
        max_players: args.max_players.or(file.max_players).unwrap_or(16).clamp(1, 255),
        rules: file.rules(),
        map_name,
        password: file.password(),
        web_map: args.web_map || file.web_map,
        trusted_proxies,
        min_mod_version: file.min_mod_version()?,
        map_check,
        mods: wanted_mods,
    };
    if cfg.password.is_some() && cfg.ws_port == 0 {
        log("The server has a password but no WebSocket port (--ws-port 0): only a game on this PC can join.");
    }
    for line in FileConfig::describe_rules(&cfg.rules, world.as_ref().map(|w| &w.traffic)) {
        log(line);
    }
    serve(cfg, world).await
}

fn main() -> ExitCode {
    let args = Args::parse();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    match rt.block_on(main_async(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log(e);
            ExitCode::FAILURE
        }
    }
}
