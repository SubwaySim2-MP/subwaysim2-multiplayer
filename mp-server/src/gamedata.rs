//! A map's Lua data (stations, timetables, depots, interlockings): MP_Data_<map>.lua, written
//! in the game by the SWS2_MultiplayerServerExport mod (JSON despite the extension; the
//! same file named MP_Data_<map>.json works too). The host makes
//! it once per game or mod update and copies it to the server.
//!
//! Stops beyond the map edge are virtual: the maps add them so passenger information shows
//! the whole line (Berlin and Hamburg: createFakeStop, platform "99"), and trains leave the
//! map before reaching them. Any map's are found with the map export: a stop at a station
//! that has no platform on the track is virtual too (mark_off_map).
//!
//! Times are minutes after midnight, as in the game: a timetable departs from its first
//! stop at `departure_time` (it can exceed 1440 for trips after midnight). A stop's
//! `departure` offset counts from the first stop's offset, which need not be 0
//! (Timetable.getDepartureOffset): stop i departs at departure_time - stops[0].departure +
//! stops[i].departure.

mod night;
mod standing;
mod timetable;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::dates;
use crate::json::{arr, as_f64, as_i64, as_str, entries, ints, obj_get, read_file, truthy};
use crate::mapdata::MapData;

use timetable::value_text;
pub use night::{in_the_way, waits_for_the_morning, NightService};
pub use standing::StandingUnit;
pub use timetable::{CustomDestination, Detour, Stop, Timetable, Waypoint};

pub const FORMAT: &str = "SWS2_Multiplayer.gamedata";
/// The format id before the mod was renamed (2026-12-19); such exports still load.
pub const FORMAT_LEGACY: &str = "UBahnSimBerlin_Multiplayer.gamedata";
pub const FORMAT_VERSION: i64 = 1;
pub const VIRTUAL_PLATFORM: &str = "99";
/// InterlockingManager.DESTINATION_NOT_IN_SERVICE
pub const NOT_IN_SERVICE: &str = "#notinservice";
/// SimpleInterlocking.DEFAULT_MAX_BLOCKS_AHEAD
const DEFAULT_MAX_BLOCKS_AHEAD: i64 = 3;

#[derive(Debug, Clone, Default)]
pub struct Composition {
    pub length: Option<f64>,
    pub vmax: Option<f64>,
    /// its units (or cars), as the game lists them
    pub vehicles: Vec<String>,
    /// s from the closing warning until all doors are closed
    pub door_time: f64,
    /// the type as the game names it ("H97 / 01", its vehicle group's title); None: an older export
    pub title: Option<String>,
}

impl Composition {
    fn parse(v: &Value) -> Composition {
        Composition {
            length: as_f64(obj_get(v, "length")),
            vmax: as_f64(obj_get(v, "vmax")),
            vehicles: arr(obj_get(v, "vehicles")).iter().filter_map(|v| v.as_str()).map(str::to_string).collect(),
            title: as_str(obj_get(v, "title")).map(str::to_string),
            door_time: door_time(arr(obj_get(v, "vehicles")).iter().filter_map(|v| v.as_str())),
        }
    }
}

/// Seconds the game's AI needs to close the doors: the warning (TrainAIController.
/// DOORS_CLOSING_WARNING_TIME), then the slowest car's animCloseWaitTimer + durationClose
/// (its data table; not in the export). For cars of mods the usual values of the game's.
pub fn door_time<'a>(vehicles: impl Iterator<Item = &'a str>) -> f64 {
    const TIMES: &[(&str, f64)] = &[
        ("Berlin_A3E", 2.0 + 3.0),
        ("Berlin_A3L92", 2.45 + 2.3),
        ("Berlin_HK", 2.45 + 2.85),
        ("Berlin_G1E", 2.45 + 2.1),
        ("Hamburg_DT4", 2.45 + 3.0),
        ("Hamburg_DT5", 1.5 + 2.233),
        // no passenger doors in their tables
        ("Berlin_Flexity", 0.0),
        ("Berlin_GI1E", 0.0),
        ("Berlin_GI1e", 0.0),
        ("Berlin_BR48", 0.0),
        ("Hamburg_BR", 0.0),
        ("Hamburg_AL1", 0.0),
        ("Hamburg_LB6", 0.0),
    ];
    let slowest = vehicles.map(|v| TIMES.iter().find(|t| v.starts_with(t.0)).map_or(2.45 + 2.85, |t| t.1)).fold(0.0, f64::max);
    2.0 + slowest
}

/// Something the game draws by chance when it creates a train: left to right, a multiple
/// unit before its cars (MPX_GameData.drawTable).
#[derive(Debug, Clone)]
pub enum Draw {
    /// one car type of a pool vehicle: (name, weight, its own draws)
    Pick(Vec<(String, f64, Vec<Draw>)>),
    /// the number of a multiple unit
    Unit { pool: String, min: i64, max: i64, step: i64, draws: Vec<Draw> },
    /// the number of a single car
    Car { pool: String, numbers: Vec<String> },
}

impl Draw {
    fn parse_list(v: Option<&Value>) -> Vec<Draw> {
        arr(v).iter().filter_map(Draw::parse).collect()
    }

    fn parse(v: &Value) -> Option<Draw> {
        let text = |v: &Value, key: &str| as_str(obj_get(v, key)).unwrap_or("").to_string();
        if let Some(options) = obj_get(v, "pick") {
            let options = arr(Some(options))
                .iter()
                .map(|o| (text(o, "name"), as_f64(obj_get(o, "weight")).unwrap_or(0.0), Draw::parse_list(obj_get(o, "draws"))))
                .collect();
            return Some(Draw::Pick(options));
        }
        if let Some(u) = obj_get(v, "unit") {
            return Some(Draw::Unit {
                pool: text(u, "pool"),
                min: as_i64(obj_get(u, "min"))?,
                max: as_i64(obj_get(u, "max"))?,
                step: as_i64(obj_get(u, "step")).unwrap_or(1).max(1),
                draws: Draw::parse_list(obj_get(v, "draws")),
            });
        }
        let numbers: Vec<String> = arr(obj_get(v, "numbers")).iter().map(value_text).collect();
        (!numbers.is_empty()).then(|| Draw::Car { pool: text(v, "car"), numbers })
    }
}

pub struct GameData {
    pub source: String,
    pub map_name: String,
    pub imported_at: String,
    /// the build of the game that made the export ("df3001"); None: an older export
    pub game_version: Option<String>,
    pub station_names: HashSet<String>,
    /// settings the server has no rule for (settings.rs), for the log
    pub unknown_settings: Vec<String>,
    /// short name -> nameFull
    full_names: HashMap<String, String>,
    pub timetables: HashMap<i64, Arc<Timetable>>,
    pub schedule: Vec<i64>,
    /// Lua wday (Sunday = 1) -> trips of that day's plan, in order
    pub day_plans: HashMap<i64, Vec<i64>>,
    /// Dates on which the map registers other timetables (Hamburg: construction and
    /// service trains by date): the calendar's first day, then per day 0 (its weekday
    /// plan) or the number of its dated plan. Dates outside run their weekday plan.
    pub calendar_first: i64,
    pub calendar: Vec<u32>,
    pub dated_plans: HashMap<u32, Vec<i64>>,
    /// the lines that also run through the nights before weekdays (the config, not the export)
    pub night_service: NightService,
    /// units that stand in sidings
    pub standing_units: Vec<StandingUnit>,
    pub compositions: HashMap<String, Composition>,
    /// what the game draws for a composition; None: exported before 2026-12-21
    pub composition_draws: Option<HashMap<String, Vec<Draw>>>,
    pub interlocking_system: Value,
    /// (interlocking name, route) for all routes, by interlocking name
    pub interlocking_routes: Vec<(String, Value)>,
    /// interlockings whose signals pick their aspect again when the train's next route is set
    pub interlocking_upgrades: HashSet<String>,
    /// interlocking name -> its type (EInterlockingType: index of its profile, from 1)
    pub interlocking_types: HashMap<String, usize>,
    /// the markers of each direction block (Interlocking directionBlocks)
    pub direction_blocks: Vec<Vec<String>>,
    /// in the interlockings' order
    pub detours: Vec<Detour>,
    pub interlocking_count: usize,
    /// BaseMap.simpleInterlockingConfig: how many blocks ahead of a train routes are set at
    /// most, on maps without an interlocking (Hamburg); None: not limited
    pub max_blocks_ahead: Option<usize>,
    pub map_plugin: Option<(String, String)>,
    pub warnings: usize,
}

/// Each stop also gets the station its track belongs to, where that is another one.
fn parse_timetables(v: &Value) -> HashMap<i64, Arc<Timetable>> {
    let track_station = |(name, station): (&'_ String, &Value)| {
        let tracks = obj_get(station, "detectorStation").and_then(|d| as_str(obj_get(d, "$station")))?;
        Some((name.clone(), tracks.to_string()))
    };
    let track_stations: HashMap<String, String> = entries(obj_get(v, "stations")).filter_map(track_station).collect();
    let stop_lists = obj_get(v, "stopLists").and_then(|s| s.as_object());
    let mut timetables = HashMap::new();
    for (k, t) in entries(obj_get(v, "timetables")) {
        let Ok(id) = k.parse::<i64>() else { continue };
        let mut timetable = Timetable::parse(id, t, stop_lists);
        for stop in &mut timetable.stops {
            if let Some(tracks) = track_stations.get(&stop.station) {
                stop.track_station.clone_from(tracks);
            }
        }
        timetables.insert(id, Arc::new(timetable));
    }
    timetables
}

/// The timetables of a plan, in order, without unknown ones.
fn known_ids(list: Option<&Value>, timetables: &HashMap<i64, Arc<Timetable>>) -> Vec<i64> {
    ints(list).into_iter().filter(|i| timetables.contains_key(i)).collect()
}

/// Which timetables run on which day (the fields of `GameData`).
#[derive(Default)]
struct Calendar {
    day_plans: HashMap<i64, Vec<i64>>,
    first: i64,
    days: Vec<u32>,
    dated_plans: HashMap<u32, Vec<i64>>,
}

impl Calendar {
    fn parse(v: &Value, timetables: &HashMap<i64, Arc<Timetable>>) -> Result<Calendar, String> {
        let mut out = Calendar::default();
        for (k, list) in entries(obj_get(v, "dayPlans")) {
            if let Ok(day) = k.parse::<i64>() {
                out.day_plans.insert(day, known_ids(Some(list), timetables));
            }
        }
        if let Some(cal) = obj_get(v, "calendar").filter(|c| c.is_object()) {
            out.first = as_str(obj_get(cal, "first"))
                .and_then(dates::parse_iso)
                .ok_or_else(|| "game data: calendar without a valid first date".to_string())?;
            out.days = arr(obj_get(cal, "days")).iter().map(|k| as_i64(Some(k)).unwrap_or(0).max(0) as u32).collect();
            for (k, list) in entries(obj_get(cal, "plans")) {
                if let Ok(n) = k.parse::<u32>() {
                    out.dated_plans.insert(n, known_ids(Some(list), timetables));
                }
            }
        }
        Ok(out)
    }
}

/// What the map's interlockings say, in the order of their names (the fields of `GameData`).
#[derive(Default)]
struct Interlockings {
    count: usize,
    routes: Vec<(String, Value)>,
    upgrades: HashSet<String>,
    types: HashMap<String, usize>,
    direction_blocks: Vec<Vec<String>>,
    detours: Vec<Detour>,
}

impl Interlockings {
    fn parse(v: &Value) -> Interlockings {
        let mut out = Interlockings::default();
        let mut all: Vec<(&String, &Value)> = entries(obj_get(v, "interlockings")).collect();
        all.sort_by_key(|x| x.0);
        out.count = all.len();
        for (name, interlocking) in all {
            if truthy(obj_get(interlocking, "aspectUpgrade")) {
                out.upgrades.insert(name.clone());
            }
            for block in arr(obj_get(interlocking, "directionBlocks")) {
                let markers: Vec<String> = arr(obj_get(block, "markers")).iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                if !markers.is_empty() {
                    out.direction_blocks.push(markers);
                }
            }
            out.detours.extend(arr(obj_get(interlocking, "detours")).iter().filter_map(Detour::parse));
            if let Some(kind) = as_f64(obj_get(interlocking, "interlockingType")) {
                out.types.insert(name.clone(), kind as usize);
            }
            out.routes.extend(arr(obj_get(interlocking, "routes")).iter().map(|route| (name.clone(), route.clone())));
        }
        out
    }
}

impl GameData {
    pub fn load(path: &Path) -> Result<GameData, String> {
        Self::from_value(&read_file(path)?, path.display().to_string())
    }

    pub fn from_value(v: &Value, source: String) -> Result<GameData, String> {
        let format = as_str(obj_get(v, "format")).unwrap_or("");
        if format != FORMAT && format != FORMAT_LEGACY {
            return Err(format!("not a game data file (format {format:?})"));
        }
        let version = as_i64(obj_get(v, "version"));
        if version != Some(FORMAT_VERSION) {
            return Err(format!("unsupported game data version {version:?} (expected {FORMAT_VERSION})"));
        }
        let timetables = parse_timetables(v);
        let calendar = Calendar::parse(v, &timetables)?;
        let interlockings = Interlockings::parse(v);
        // the game reads it only where the map has no interlocking (ControlCenter.setupInterlocking)
        let max_blocks_ahead = obj_get(v, "map")
            .and_then(|m| obj_get(m, "simpleInterlockingConfig"))
            .filter(|c| c.is_object() && interlockings.count == 0)
            .map(|c| as_i64(obj_get(c, "maxBlocksAhead")).unwrap_or(DEFAULT_MAX_BLOCKS_AHEAD).max(0) as usize);
        let map_plugin = obj_get(v, "mapPlugin").and_then(|p| {
            Some((as_str(obj_get(p, "kind"))?.to_string(), as_str(obj_get(p, "name"))?.to_string()))
        });
        let compositions: HashMap<String, Composition> = entries(obj_get(v, "compositions")).map(|(k, c)| (k.clone(), Composition::parse(c))).collect();
        Ok(GameData {
            source,
            unknown_settings: crate::settings::unknown_settings(v),
            full_names: entries(obj_get(v, "stations")).filter_map(|(k, s)| Some((k.clone(), as_str(obj_get(s, "nameFull"))?.to_string()))).collect(),
            map_name: as_str(obj_get(v, "mapName")).unwrap_or("").to_string(),
            imported_at: obj_get(v, "importedAt").map(value_text).unwrap_or_default(),
            game_version: as_str(obj_get(v, "gameVersion")).and_then(crate::mapcheck::build),
            station_names: entries(obj_get(v, "stations")).map(|(k, _)| k.clone()).collect(),
            schedule: known_ids(obj_get(v, "schedule"), &timetables),
            timetables,
            day_plans: calendar.day_plans,
            calendar_first: calendar.first,
            calendar: calendar.days,
            dated_plans: calendar.dated_plans,
            night_service: NightService::default(),
            standing_units: standing::standing_units(v, &compositions),
            compositions,
            composition_draws: obj_get(v, "compositionDraws")
                .filter(|c| c.is_object())
                .map(|c| entries(Some(c)).map(|(k, d)| (k.clone(), Draw::parse_list(Some(d)))).collect()),
            interlocking_system: obj_get(v, "interlockingSystem").cloned().unwrap_or(Value::Null),
            interlocking_routes: interlockings.routes,
            interlocking_upgrades: interlockings.upgrades,
            interlocking_types: interlockings.types,
            direction_blocks: interlockings.direction_blocks,
            detours: interlockings.detours,
            interlocking_count: interlockings.count,
            max_blocks_ahead,
            map_plugin,
            warnings: arr(obj_get(v, "warnings")).len(),
        })
    }

    /// Mark stops at stations without any platform in the map export as virtual (the
    /// station lies beyond the map edge or is not built) and index the stops on the map.
    /// Returns those station names. Call once, before the timetables are shared.
    pub fn mark_off_map(&mut self, map: &MapData) -> Vec<String> {
        let on_map: HashSet<&String> =
            map.stations.iter().filter(|(_, st)| !st.platforms.is_empty()).map(|(n, _)| n).collect();
        let mut off = HashSet::new();
        for tt in self.timetables.values_mut() {
            let tt = Arc::get_mut(tt).expect("mark_off_map before the timetables are shared");
            for s in tt.stops.iter_mut() {
                s.off_map = !on_map.contains(&s.station);
                if s.off_map && s.platform.as_deref() != Some(VIRTUAL_PLATFORM) {
                    off.insert(s.station.clone());
                }
            }
            tt.real = (0..tt.stops.len()).filter(|&i| !tt.stops[i].is_virtual()).collect();
        }
        let mut off: Vec<String> = off.into_iter().collect();
        off.sort();
        off
    }

    /// The destination a train shows before the stop `index` (into `stops`) of the first of these
    /// trips, in lower case, as interlocking routes exclude them (InterlockingManager.
    /// _getDestination, Timetable.getDestinationDisplayData).
    pub fn destination(&self, trips: &[Arc<Timetable>], index: usize) -> Option<String> {
        let trip = trips.first()?;
        if trip.is_service_run {
            return Some(NOT_IN_SERVICE.to_string());
        }
        let shows = |s: &Stop| s.open_doors || s.force_show_pis;
        // also behind the stop where the trip ends early
        let last = trip.stops.iter().rposition(shows).unwrap_or(trip.last_index());
        // the stop before `index`, counted from 1 (0: none)
        if last < index {
            if let Some(next) = trips.get(1).filter(|n| trip.followup_id == Some(n.id) && trip.keeps_passengers_for(n)) {
                if !next.stops.is_empty() {
                    return self.destination(&trips[1..], 1);
                }
            }
        }
        let name = |station: &str| self.full_names.get(station).map_or(station, |n| n.as_str()).to_ascii_lowercase();
        let calls_at = |station: &str| trip.stops[..=last].iter().any(|s| s.station == station && s.open_doors && s.stop_at_station);
        for custom in trip.stops.get(index.saturating_sub(1)..=last).into_iter().flatten().filter_map(|s| s.custom_destination.as_ref()) {
            match (&custom.station, &custom.text) {
                (Some(station), text) if calls_at(station) => return Some(text.as_ref().map_or_else(|| name(station), |t| t.to_ascii_lowercase())),
                (None, Some(text)) => return Some(text.to_ascii_lowercase()),
                _ => {}
            }
        }
        trip.stops.get(last).map(|s| name(&s.station))
    }

    /// The day's trips as the game dispatches them, in order: the date's own plan when
    /// the map registers other timetables on it, else its weekday's.
    pub fn trips_for(&self, unix_day: i64) -> Vec<Arc<Timetable>> {
        let dated = usize::try_from(unix_day - self.calendar_first)
            .ok()
            .and_then(|i| self.calendar.get(i))
            .filter(|&&k| k != 0)
            .and_then(|k| self.dated_plans.get(k));
        let ids = match dated {
            Some(ids) => Some(ids),
            None => self.day_plans.get(&dates::lua_wday(unix_day)),
        };
        ids.map(|ids| ids.iter().map(|i| self.timetables[i].clone()).collect()).unwrap_or_default()
    }

    /// (first, last day) of the calendar of dated plans, if the map has any.
    pub fn calendar_range(&self) -> Option<(i64, i64)> {
        (!self.dated_plans.is_empty() && !self.calendar.is_empty())
            .then(|| (self.calendar_first, self.calendar_first + self.calendar.len() as i64 - 1))
    }

    /// Split a day's trips into chains run by one train each (source -> followup links), as far
    /// as the train goes on (continueToFollowup). Links to trips outside the list (the previous
    /// or next day) are cut; traffic.rs joins them (`next_day_trip`).
    pub fn circulations(&self, trips: &[Arc<Timetable>]) -> Vec<Vec<Arc<Timetable>>> {
        Self::chains(trips, false)
    }

    /// `all`: along every link, also where another train runs the next trip.
    fn chains(trips: &[Arc<Timetable>], all: bool) -> Vec<Vec<Arc<Timetable>>> {
        let by_id: HashMap<i64, &Arc<Timetable>> = trips.iter().map(|t| (t.id, t)).collect();
        let mut chains = Vec::new();
        for t in trips {
            // a link to another day stays cut: before a weekday the list has night trips of
            // Saturday, which Friday's own trips lead to as well
            if t.source_id.and_then(|s| by_id.get(&s)).is_some_and(|s| (all || s.continues) && s.days_until(t) == 0) {
                continue;
            }
            let mut chain = Vec::new();
            let mut seen = HashSet::new();
            let mut cur = Some(t);
            while let Some(c) = cur {
                if !seen.insert(c.id) {
                    break;
                }
                chain.push(c.clone());
                cur = c.followup_id.filter(|_| all || c.continues).and_then(|f| by_id.get(&f).copied()).filter(|n| c.days_until(n) == 0);
            }
            chains.push(chain);
        }
        chains
    }

    /// The trip of the next day the train of this one goes on with (ControlCenterTrip,
    /// timetableTerminated). Each day plan has its own copy of it, with another id: the key tells
    /// which trip of the next day's plan it is.
    pub fn next_day_trip(&self, trip: &Timetable) -> Option<&Arc<Timetable>> {
        let next = self.timetables.get(&trip.followup_id.filter(|_| trip.continues)?)?;
        (trip.days_until(next) == 1).then_some(next)
    }

    /// The same backwards: the trip of the day before whose train runs this one.
    pub fn day_before_trip(&self, trip: &Timetable) -> Option<&Arc<Timetable>> {
        let before = self.timetables.get(&trip.source_id?)?;
        (before.continues && before.days_until(trip) == 1).then_some(before)
    }

    /// Course numbers (Umlauf) of a day, by trip id, as the game gives them
    /// (ControlCenter._rebuildCourseNumberCache): per line from 1 in the order the trains
    /// start, unless the map gives one of the train's trips a number. Wants all trips of the
    /// day, also those not run at the server's density.
    pub fn course_numbers(&self, trips: &[Arc<Timetable>]) -> HashMap<i64, u16> {
        let mut by_line: HashMap<String, Vec<Vec<Arc<Timetable>>>> = HashMap::new();
        for chain in Self::chains(trips, true) {
            let line = chain.iter().find(|t| !t.is_service_run && !t.line.is_empty()).unwrap_or(&chain[0]).line.clone();
            by_line.entry(line).or_default().push(chain);
        }
        let mut out = HashMap::new();
        for chains in by_line.values_mut() {
            chains.sort_by(|a, b| {
                a[0].first_arrival().total_cmp(&b[0].first_arrival()).then_with(|| a[0].game_key().cmp(&b[0].game_key()))
            });
            for (i, chain) in chains.iter().enumerate() {
                let own = chain.iter().find_map(|t| t.service_no).and_then(|n| u16::try_from(n).ok());
                let number = own.unwrap_or((i % 99 + 1) as u16);
                for t in chain {
                    out.insert(t.id, number);
                }
            }
        }
        out
    }

    pub fn summary(&self) -> String {
        let mut lines: Vec<&str> =
            self.schedule.iter().map(|i| self.timetables[i].line.as_str()).filter(|l| !l.is_empty()).collect();
        lines.sort();
        lines.dedup();
        format!(
            "map {}: {} stations, {} scheduled timetables (lines {}), {} timetables in total, {} interlockings with {} routes",
            self.map_name,
            self.station_names.len(),
            self.schedule.len(),
            lines.join(", "),
            self.timetables.len(),
            self.interlocking_count,
            self.interlocking_routes.len()
        )
    }

    /// Problems within the data and against the track of the map export.
    pub fn validate(&self, map: Option<&MapData>) -> Vec<String> {
        let mut problems = Vec::new();
        let mut ids: Vec<&i64> = self.timetables.keys().collect();
        ids.sort();
        for id in &ids {
            let t = &self.timetables[id];
            for (i, s) in t.stops.iter().enumerate() {
                if !self.station_names.contains(&s.station) {
                    problems.push(format!("timetable {} ({}) stop {}: unknown station {}", t.id, t.line, i + 1, s.station));
                }
            }
        }
        let Some(map) = map else { return problems };
        if !map.map_name.is_empty() && map.map_name != self.map_name {
            problems.push(format!("map export is for {}, game data for {}", map.map_name, self.map_name));
        }
        let mut used: Vec<((String, String), String)> = Vec::new();
        let mut seen = HashSet::new();
        for id in &self.schedule {
            let t = &self.timetables[id];
            for s in &t.stops {
                if s.platform.as_deref() == Some(VIRTUAL_PLATFORM) {
                    continue;
                }
                for p in s.platform.iter().chain(s.alt_platforms.iter()) {
                    if seen.insert((s.station.clone(), p.clone())) {
                        used.push(((s.station.clone(), p.clone()), t.line.clone()));
                    }
                }
            }
        }
        used.sort();
        for ((station, platform), line) in used {
            match map.stations.get(&station) {
                Some(st) if !st.platforms.is_empty() && st.platform(&platform).is_none() => {
                    problems.push(format!("platform {station}/{platform} (used by {line}) missing in the map export"))
                }
                _ => {}
            }
        }
        let names: HashSet<&str> =
            map.signals.iter().filter_map(|s| s.name.as_deref()).filter(|n| *n != "Signal").collect();
        for (il, route) in &self.interlocking_routes {
            if let Some(sig) = as_str(obj_get(route, "signal")) {
                if !sig.is_empty() && !names.contains(sig) {
                    problems.push(format!(
                        "interlocking {il} route {}: signal {sig} not on the map",
                        as_str(obj_get(route, "name")).unwrap_or("?")
                    ));
                }
            }
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dated_plans() {
        let tt = |id: i64| serde_json::json!({ "id": id, "line": "U1", "departureTime": 600, "stops": [] });
        let v = serde_json::json!({
            "format": FORMAT, "version": FORMAT_VERSION,
            "timetables": { "1": tt(1), "2": tt(2), "3": tt(3) },
            "dayPlans": { "1": [1], "2": [1], "3": [1], "4": [1], "5": [1], "6": [1], "7": [1] },
            // 2026-12-19 (a Saturday) runs plan 1, the 20th its weekday plan, the 21st plan 2
            "calendar": { "first": "2026-12-19", "days": [1, 0, 2], "plans": { "1": [2], "2": [3, 1] } },
        });
        let data = GameData::from_value(&v, "test".into()).unwrap();
        let ids = |day: i64| data.trips_for(day).iter().map(|t| t.id).collect::<Vec<_>>();
        let first = dates::days_from_civil(2026, 12, 19);
        assert_eq!(ids(first - 1), vec![1]);
        assert_eq!(ids(first), vec![2]);
        assert_eq!(ids(first + 1), vec![1]);
        assert_eq!(ids(first + 2), vec![3, 1]);
        assert_eq!(ids(first + 3), vec![1]);
        assert_eq!(data.calendar_range(), Some((first, first + 2)));
    }

    /// Per line from 1 by the first arrival, one number for all trips of a train; a number
    /// given by the map counts for the whole train.
    #[test]
    fn course_numbers() {
        let tt = |id: i64, line: &str, time: i64, next: Option<i64>, prev: Option<i64>| {
            serde_json::json!({ "id": id, "line": line, "departureTime": time, "isServiceRun": line.is_empty(),
                "followupTimetable": next.map(|n| serde_json::json!({ "$timetable": n })),
                "sourceTimetable": prev.map(|n| serde_json::json!({ "$timetable": n })),
                "stops": [{ "station": { "$station": "Xs" }, "platform": 1, "departure": 1 }] })
        };
        let mut numbered = tt(6, "U2", 700, None, None);
        numbered["serviceNo"] = 314.into();
        let v = serde_json::json!({
            "format": FORMAT, "version": FORMAT_VERSION,
            "timetables": { "1": tt(1, "U1", 620, None, None), "2": tt(2, "", 600, Some(3), None), "3": tt(3, "U1", 610, None, Some(2)),
                "4": tt(4, "U2", 500, None, None), "5": tt(5, "U1", 605, None, None), "6": numbered },
            "dayPlans": { "1": [1, 2, 3, 4, 5, 6] },
        });
        let data = GameData::from_value(&v, "test".into()).unwrap();
        let trips: Vec<_> = data.timetables.values().cloned().collect();
        let numbers = data.course_numbers(&trips);
        let of = |id: i64| numbers[&id];
        assert_eq!((of(2), of(3)), (1, 1), "the depot run belongs to the U1 train");
        assert_eq!((of(5), of(1)), (2, 3));
        assert_eq!((of(4), of(6)), (1, 314));
        assert!(data.composition_draws.is_none(), "an older export has none");
    }

    /// Trips one train runs, trips another one goes on with, and trips of the next day.
    #[test]
    fn links_between_trips() {
        let tt = |id: i64, time: i64, next: Option<i64>, prev: Option<i64>, goes_on: bool| {
            serde_json::json!({ "id": id, "line": "U1", "departureTime": time, "continueToFollowup": goes_on,
                "followupTimetable": next.map(|n| serde_json::json!({ "$timetable": n })),
                "sourceTimetable": prev.map(|n| serde_json::json!({ "$timetable": n })),
                "stops": [{ "station": { "$station": "A" }, "platform": 1, "departure": 0 }, { "station": { "$station": "B" }, "platform": 1, "departure": 30 }] })
        };
        let v = serde_json::json!({
            "format": FORMAT, "version": FORMAT_VERSION,
            "timetables": { "1": tt(1, 600, Some(2), None, true), "2": tt(2, 640, Some(3), Some(1), false), "3": tt(3, 680, None, Some(2), true),
                "4": tt(4, 1430, Some(5), None, true), "5": tt(5, 25, None, Some(4), true), "6": tt(6, 1430, Some(7), None, false), "7": tt(7, 25, None, Some(6), true) },
            "dayPlans": { "1": [1, 2, 3, 4, 5, 6, 7] },
        });
        let data = GameData::from_value(&v, "test".into()).unwrap();
        let trips: Vec<_> = [1, 2, 3].iter().map(|id| data.timetables[id].clone()).collect();
        let ids = |chains: Vec<Vec<Arc<Timetable>>>| chains.iter().map(|c| c.iter().map(|t| t.id).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(ids(data.circulations(&trips)), [vec![1, 2], vec![3]]);
        let numbers = data.course_numbers(&trips);
        assert!(numbers[&1] == numbers[&3], "still one course (_rebuildCourseNumberCache)");
        let next = |id: i64| data.next_day_trip(&data.timetables[&id]).map(|t| t.id);
        let before = |id: i64| data.day_before_trip(&data.timetables[&id]).map(|t| t.id);
        assert_eq!([next(1), next(4), next(6)], [None, Some(5), None], "the same day, the next, another train");
        assert_eq!([before(2), before(5), before(7)], [None, Some(4), None]);
    }

    /// A small file: shared stop lists, virtual stops, day plans, validation against a map
    /// export (stations off the map, alternative platforms, route signals).
    #[test]
    fn loader_and_validation() {
        let stop = |station: &str, platform: serde_json::Value, departure: f64| {
            serde_json::json!({ "station": { "$station": station }, "platform": platform, "departure": departure })
        };
        let mut b = stop("B", "2".into(), 3.0);
        b["altPlatform"] = serde_json::json!(["3"]);
        let game = serde_json::json!({
            "format": FORMAT, "version": FORMAT_VERSION, "mapName": "Testmap",
            "stations": { "A": { "nameShort": "A" }, "B": { "nameShort": "B" }, "X": { "nameShort": "X", "isHidden": true },
                          "Y": { "nameShort": "Y" } },
            "stopLists": { "1": [stop("A", 1.into(), 0.0), b, stop("X", 99.into(), 6.0)] },
            "timetables": {
                "1": { "line": "U9", "departureTime": 300, "dayMask": 62, "stops": { "$stops": 1 } },
                "2": { "line": "U9", "departureTime": 310, "dayMask": 65, "stops": { "$stops": 1 } },
                "3": { "line": "U9", "departureTime": 1450, "stops": { "$stops": 1 } },
                "4": { "line": "", "departureTime": 0, "isServiceRun": true, "stops": [stop("B", "2".into(), 0.0), stop("Y", "1".into(), 2.0)] }
            },
            "schedule": [3, 1, 2, 77],
            "dayPlans": { "1": [2, 3], "2": [1, 3] },
            "interlockings": { "Stw_A": { "routes": [{ "name": "a1", "signal": "A#A1" }, { "name": "b1", "signal": "B#X9" }],
                "detours": [{ "signal": "A#A1", "via": ["W1"] }, { "signal": "A#A1", "via": ["W1", "W2"], "waitTime": 30 },
                            { "signal": "A#A1", "via": [] }, { "via": ["W1"] }, { "signal": "A#A1", "via": ["W1"], "waitTime": -1 }] } }
        });
        let map = serde_json::json!({
            "format": "SWS2_Multiplayer.map", "version": 1, "mapName": "Testmap",
            "segments": [{ "id": 1, "length": 100, "reverse": 2, "next": [] }, { "id": 2, "length": 100, "reverse": 1, "next": [] }],
            "signals": [{ "id": "s1", "name": "A#A1", "segment": 1, "distance": 10 }],
            "stations": [{ "nameShort": "A", "platforms": [{ "number": "1", "segments": [1] }] },
                         { "nameShort": "B", "platforms": [{ "number": "2", "segments": [1] }] },
                         { "nameShort": "Y", "platforms": [] }]
        });
        let map = MapData::from_value(&map, "map".into()).unwrap();
        let mut g = GameData::from_value(&game, "game".into()).unwrap();

        assert_eq!(g.station_names.len(), 4, "stations");
        assert_eq!(g.schedule, vec![3, 1, 2], "schedule keeps the game's order, unknown ids dropped");
        let stations: Vec<&str> = g.timetables[&2].stops.iter().map(|s| s.station.as_str()).collect();
        assert_eq!(stations, ["A", "B", "X"], "shared stop list resolved");
        assert_eq!(g.timetables[&1].stops[0].platform.as_deref(), Some("1"), "platform numbers become strings");
        assert_eq!(g.timetables[&1].stops[1].alt_platforms, ["3"], "alternative platforms");
        assert_eq!(g.timetables[&1].time_of(1), 303.0, "absolute departure time");
        assert!(g.timetables[&4].is_service_run && g.timetables[&4].stops[0].station == "B", "inline stop list");
        assert_eq!(g.interlocking_routes.len(), 2, "interlocking routes");
        let detours: Vec<_> = g.detours.iter().map(|d| (d.signal.as_str(), d.via.len(), d.wait_time)).collect();
        assert_eq!(detours, [("A#A1", 1, 10.0), ("A#A1", 2, 30.0)], "detours, without the ones the game leaves out");
        let monday = crate::dates::parse_iso("2026-12-14").unwrap();
        let sunday = crate::dates::parse_iso("2026-12-20").unwrap();
        let ids = |day| g.trips_for(day).iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(monday), [1, 3], "Monday: weekday trip + daily trip");
        assert_eq!(ids(sunday), [2, 3], "Sunday: weekend trip + daily trip");
        assert!(ids(crate::dates::parse_iso("2026-12-15").unwrap()).is_empty(), "a day without a plan: no trips");

        let off = g.mark_off_map(&map);
        assert_eq!(off, ["Y"], "a station without platforms on the map is off the map (X is virtual anyway)");
        let t1 = &g.timetables[&1];
        assert!(t1.stops[2].is_virtual() && t1.real == [0, 1], "platform 99 is a virtual stop");
        assert!(g.timetables[&4].stops[1].is_virtual() && g.timetables[&4].real == [0], "a stop off the map is virtual");

        let problems = g.validate(Some(&map));
        assert!(problems.iter().any(|p| p.contains("B/3")), "alternative platform missing on the map: {problems:?}");
        assert!(!problems.iter().any(|p| p.contains("X/")), "virtual stops are not checked");
        assert!(problems.iter().any(|p| p.contains("B#X9")) && !problems.iter().any(|p| p.contains("A#A1")), "unknown route signal");
        assert_eq!(problems.len(), 2, "nothing else reported: {problems:?}");
    }
}
