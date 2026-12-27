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

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::dates;
use crate::json::{arr, as_f64, as_i64, as_str, obj_get, truthy};
use crate::mapdata::MapData;

pub const FORMAT: &str = "SWS2_Multiplayer.gamedata";
/// The format id before the mod was renamed (2026-12-19); such exports still load.
pub const FORMAT_LEGACY: &str = "UBahnSimBerlin_Multiplayer.gamedata";
pub const FORMAT_VERSION: i64 = 1;
pub const VIRTUAL_PLATFORM: &str = "99";
/// InterlockingManager.DESTINATION_NOT_IN_SERVICE
pub const NOT_IN_SERVICE: &str = "#notinservice";
const DEFAULT_PASS_BY_SPEED: f64 = 20.0;
/// SimpleInterlocking.DEFAULT_MAX_BLOCKS_AHEAD
const DEFAULT_MAX_BLOCKS_AHEAD: i64 = 3;
/// s: Interlocking.DEFAULT_DETOUR_WAIT_TIME
const DEFAULT_DETOUR_WAIT_TIME: f64 = 10.0;

/// A point the way to a stop has to run over, and the direction of travel there
/// (x, y, z in metres).
#[derive(Debug, Clone, PartialEq)]
pub struct Waypoint {
    pub location: [f64; 3],
    pub forward: [f64; 3],
}

impl Waypoint {
    fn parse(v: &Value) -> Option<Waypoint> {
        let vector = |key: &str| {
            let o = obj_get(v, key)?;
            Some([as_f64(obj_get(o, "x"))?, as_f64(obj_get(o, "y"))?, as_f64(obj_get(o, "z"))?])
        };
        Some(Waypoint { location: vector("location")?, forward: vector("forward")? })
    }
}

/// Another way for trains whose regular route from a signal stays blocked (Interlocking
/// detours).
#[derive(Debug, Clone, PartialEq)]
pub struct Detour {
    pub signal: String,
    /// markers it runs over
    pub via: Vec<String>,
    /// s a train waits at the signal before it takes it
    pub wait_time: f64,
}

impl Detour {
    /// None: the game leaves it out too (Interlocking._resolveDetour).
    fn parse(v: &Value) -> Option<Detour> {
        let via = arr(obj_get(v, "via")).iter().map(|x| x.as_str().map(str::to_string)).collect::<Option<Vec<_>>>()?;
        let wait_time = match obj_get(v, "waitTime") {
            None | Some(Value::Null) => DEFAULT_DETOUR_WAIT_TIME,
            Some(t) => t.as_f64().filter(|t| *t >= 0.0)?,
        };
        Some(Detour { signal: as_str(obj_get(v, "signal"))?.to_string(), via, wait_time }).filter(|d| !d.via.is_empty())
    }
}

#[derive(Debug, Clone)]
pub struct Stop {
    pub station: String,
    /// the station whose platforms these are (detectorStation): in Hamburg BK and BA are one, with
    /// a name for each end of the U3
    pub track_station: String,
    pub platform: Option<String>,
    pub departure: f64,
    pub arrival: Option<f64>,
    pub speed_limit: Option<f64>,
    /// the routes here are on sight (forceOnSight)
    pub force_on_sight: bool,
    /// from this stop's routes on the trip is shunting (on sight too), or no longer
    pub shunting_mode: Option<bool>,
    pub open_doors: bool,
    /// false: the train passes (unless it turns around here)
    pub stop_at_station: bool,
    /// km/h it passes at (TrainAIController.updateApproach)
    pub pass_by_speed: f64,
    /// counts as a stop for passengers although the doors stay closed
    pub force_show_pis: bool,
    /// never leaves early here
    pub wait_for_departure: bool,
    /// minutes ahead the routes on from here may be set (ControlCenterTrip: default 4)
    pub route_setting_max_eta: Option<f64>,
    /// s a train waits here before the routes on are set
    pub route_setting_wait_timer: Option<f64>,
    /// the routes on from here are set only once the train is here (waitForDepartureApproval)
    pub departure_approval: bool,
    /// the route into the stop may be set with a train on its track: then it is on sight
    pub allow_on_sight: bool,
    /// a destination of its own that the trains show from here on (pisData)
    pub custom_destination: Option<Box<CustomDestination>>,
    pub alt_platforms: Vec<String>,
    /// the way here, where the shortest one is not the regular one (ControlCenterTrip.
    /// runPathfindingWithVias)
    pub via: Vec<Waypoint>,
    /// platform direction (1 or 2) the map gives the stop; most have none, see
    /// Traffic::stop_directions
    pub direction: Option<usize>,
    /// the train changes ends here
    pub turn_around: bool,
    /// the driver needs at most 3 s to the other cab
    pub fast_turn_around: bool,
    pub off_map: bool,
}

/// pisData.customDestination and customDestinationText of a stop.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomDestination {
    /// only for trains that stop at this station
    pub station: Option<String>,
    /// else the station's name
    pub text: Option<String>,
}

fn station_ref(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::Object(o)) => o.get("$station").and_then(|s| s.as_str()),
        Some(Value::String(s)) => Some(s),
        _ => None,
    }
}

impl Stop {
    fn parse(v: &Value) -> Stop {
        let station = station_ref(obj_get(v, "station")).unwrap_or("");
        let pis = obj_get(v, "pisData");
        let custom = CustomDestination {
            station: pis.and_then(|p| station_ref(obj_get(p, "customDestination"))).map(str::to_string),
            text: pis.and_then(|p| as_str(obj_get(p, "customDestinationText"))).map(str::to_string),
        };
        Stop {
            station: station.to_string(),
            track_station: station.to_string(),
            platform: obj_get(v, "platform").filter(|p| !p.is_null()).map(value_text),
            departure: as_f64(obj_get(v, "departure")).unwrap_or(0.0),
            arrival: as_f64(obj_get(v, "arrival")),
            speed_limit: as_f64(obj_get(v, "speedLimit")),
            force_on_sight: truthy(obj_get(v, "forceOnSight")),
            shunting_mode: obj_get(v, "shuntingMode").and_then(|b| b.as_bool()),
            open_doors: obj_get(v, "openDoors").map(|b| truthy(Some(b))).unwrap_or(true),
            stop_at_station: obj_get(v, "stopAtStation").map(|b| truthy(Some(b))).unwrap_or(true),
            pass_by_speed: as_f64(obj_get(v, "passBySpeed")).unwrap_or(DEFAULT_PASS_BY_SPEED),
            force_show_pis: truthy(obj_get(v, "forceShowPIS")),
            wait_for_departure: truthy(obj_get(v, "waitForDeparture")),
            route_setting_max_eta: as_f64(obj_get(v, "routeSettingMaxETA")),
            route_setting_wait_timer: as_f64(obj_get(v, "routeSettingWaitTimer")),
            departure_approval: obj_get(v, "waitForDepartureApproval").is_some_and(|a| !a.is_null()),
            allow_on_sight: truthy(obj_get(v, "allowOnSight")),
            custom_destination: (custom.station.is_some() || custom.text.is_some()).then(|| Box::new(custom)),
            alt_platforms: arr(obj_get(v, "altPlatform")).iter().map(value_text).collect(),
            via: arr(obj_get(v, "via")).iter().filter_map(Waypoint::parse).collect(),
            direction: as_i64(obj_get(v, "direction")).filter(|d| (1..=2).contains(d)).map(|d| d as usize),
            turn_around: truthy(obj_get(v, "turnAround")),
            fast_turn_around: truthy(obj_get(v, "fastTurnAround")),
            off_map: false,
        }
    }

    /// Does a train that stands at `platform` of the stop `last` already stand where this one is? As
    /// the game takes over an alternative platform for the next trip (ControlCenterTrip).
    pub fn is_where(&self, last: &Stop, platform: &str) -> bool {
        self.track_station == last.track_station
            && (self.platform.as_deref() == Some(platform) || self.alt_platforms.iter().any(|p| p == platform))
    }

    pub fn is_virtual(&self) -> bool {
        self.platform.as_deref() == Some(VIRTUAL_PLATFORM) || self.off_map
    }
}

/// str() of a JSON scalar, as Python's str(platform) gives it ("2", "2.5", "None").
fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => n.to_string(),
        },
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// A timetable template, or a trip of a day plan (an instance the game's dispatching made:
/// then `source_id` / `followup_id` link the trips one train runs in a row).
#[derive(Debug, Clone)]
pub struct Timetable {
    pub id: i64,
    pub line: String,
    pub departure_time: f64,
    pub day_mask: Option<i64>,
    pub stops: Vec<Stop>,
    /// indices of the stops on the map (without the virtual ones)
    pub real: Vec<usize>,
    /// composition name -> weight, in the game's order
    pub compositions: Vec<(String, f64)>,
    pub is_service_run: bool,
    /// stands in a depot track until the next trip
    pub is_parking: bool,
    /// its first or last stop is a parking space the dispatching chose (Depot.linkServices)
    pub starts_in_depot: bool,
    pub ends_in_depot: bool,
    pub hidden: bool,
    pub run_ai_service: bool,
    pub density_priority: Option<i64>,
    pub source_id: Option<i64>,
    pub followup_id: Option<i64>,
    pub last_stop_index: Option<i64>,
    /// the train goes on with the next trip (continueToFollowup)
    pub continues: bool,
    /// a course number the map gives the trip (Timetable.setServiceNumber)
    pub service_no: Option<i64>,
}

/// min a trip may start before the one it follows ends (the map's own links are not checked)
const LINK_SLACK: f64 = 60.0;

fn timetable_ref(v: Option<&Value>) -> Option<i64> {
    as_i64(obj_get(v?, "$timetable"))
}

impl Timetable {
    fn parse(id: i64, v: &Value, stop_lists: Option<&Map<String, Value>>) -> Timetable {
        let mut stops_v = obj_get(v, "stops");
        if let Some(r) = stops_v.and_then(|s| obj_get(s, "$stops")) {
            let key = match r {
                Value::String(s) => s.clone(),
                other => value_text(other),
            };
            stops_v = stop_lists.and_then(|m| m.get(&key));
        }
        let stops: Vec<Stop> = arr(stops_v).iter().map(Stop::parse).collect();
        let compositions = obj_get(v, "trainCompositions")
            .and_then(|c| c.as_object())
            .map(|m| m.iter().map(|(k, w)| (k.clone(), as_f64(Some(w)).unwrap_or(0.0))).collect())
            .unwrap_or_default();
        Timetable {
            id,
            line: as_str(obj_get(v, "line")).unwrap_or("").to_string(),
            departure_time: as_f64(obj_get(v, "departureTime")).unwrap_or(0.0),
            day_mask: as_i64(obj_get(v, "dayMask")),
            real: Vec::new(),
            stops,
            compositions,
            is_service_run: truthy(obj_get(v, "isServiceRun")),
            is_parking: truthy(obj_get(v, "_isParking")),
            starts_in_depot: truthy(obj_get(v, "startsInDepot")),
            ends_in_depot: truthy(obj_get(v, "endsInDepot")),
            hidden: truthy(obj_get(v, "hidden")),
            run_ai_service: obj_get(v, "runAIService").map(|b| truthy(Some(b))).unwrap_or(true),
            density_priority: as_i64(obj_get(v, "_densityPriority")),
            source_id: timetable_ref(obj_get(v, "sourceTimetable")),
            followup_id: timetable_ref(obj_get(v, "followupTimetable")),
            last_stop_index: as_i64(obj_get(v, "lastStopIndex")),
            continues: obj_get(v, "continueToFollowup").is_none_or(|b| truthy(Some(b))),
            service_no: as_i64(obj_get(v, "serviceNo")),
        }
    }

    /// Like Timetable.getRunAIService: density is ETimetableDensityPriority (1 Always ... 3
    /// Low, 4 Off). Higher values run more lines.
    pub fn runs_at_density(&self, density: i64) -> bool {
        if !self.run_ai_service || density >= 4 {
            return false;
        }
        self.density_priority.is_none_or(|p| p <= density)
    }

    /// Index of the last stop the game runs (lastStopIndex; the rest is only displayed).
    fn last_index(&self) -> usize {
        let n = self.last_stop_index.filter(|&i| i > 0).unwrap_or(self.stops.len() as i64) as usize;
        n.min(self.stops.len()).saturating_sub(1)
    }

    /// The stops (indexes into `real`) in a depot, at a space that each game gives out itself.
    pub fn depot_stops(&self) -> Vec<usize> {
        let first = (self.starts_in_depot && self.real.first() == Some(&0)).then_some(0);
        let last = (self.ends_in_depot && self.real.last().is_some_and(|&s| s == self.last_index())).then(|| self.real.len() - 1);
        first.into_iter().chain(last).collect()
    }

    /// Is the stop (index into `real`) the last passenger stop or behind it
    /// (Timetable.getLastPassengerStopIndex)?
    pub fn passengers_end_by(&self, i: usize) -> bool {
        let last = self.last_index();
        let passenger = (0..=last).rev().find(|&k| self.stops.get(k).is_some_and(|s| s.open_doors || s.force_show_pis));
        self.real[i] >= passenger.unwrap_or(last)
    }

    /// Timetable.continueToFollowupWithPassengers(false): passengers for the next trip stay on.
    fn keeps_passengers_for(&self, next: &Timetable) -> bool {
        let last = self.last_index();
        let (Some(stop), Some(first)) = (self.stops.get(last), next.stops.first()) else { return false };
        let ends_with_passengers = stop.open_doors || stop.force_show_pis || !self.stops[..last].iter().any(|s| s.open_doors || s.force_show_pis);
        if !self.continues || next.is_service_run || !ends_with_passengers {
            return false;
        }
        let shares_tracks = stop.track_station != stop.station && first.track_station != first.station && stop.track_station == first.track_station;
        if (stop.station == first.station || shares_tracks) && stop.platform != first.platform {
            return false;
        }
        !stop.turn_around
    }

    /// Is the stop (index into `real`) the last one the game runs?
    pub fn is_last(&self, i: usize) -> bool {
        self.real[i] >= self.last_index()
    }

    /// Does a train pass the stop (index into `real`) without stopping? The first and the last
    /// stop on the map don't count: a train starts or ends there.
    pub fn passes(&self, i: usize) -> bool {
        let stop = self.real_stop(i);
        i > 0 && i + 1 < self.real.len() && !stop.stop_at_station && !stop.turn_around && !stop.wait_for_departure
    }

    /// Minutes to add to a stop's `departure` (Timetable.getDepartureOffset).
    pub fn offset(&self) -> f64 {
        self.departure_time - self.stops.first().map(|s| s.departure).unwrap_or(0.0)
    }

    /// Minutes after midnight of the departure from a stop (index into `stops`).
    pub fn time_of(&self, stop: usize) -> f64 {
        self.offset() + self.stops[stop].departure
    }

    pub fn real_stop(&self, i: usize) -> &Stop {
        &self.stops[self.real[i]]
    }

    /// Are the routes to a stop on the map on sight: forceOnSight, or the trip is shunting since
    /// this stop or an earlier one (ControlCenterTrip.executeCurrentCommand, addRouteSection)?
    pub fn on_sight(&self, i: usize) -> bool {
        let i = self.real[i];
        self.stops[i].force_on_sight || self.stops[..=i].iter().rev().find_map(|s| s.shunting_mode) == Some(true)
    }

    /// Time of a stop on the map (index into `real`).
    pub fn real_time(&self, i: usize) -> f64 {
        self.time_of(self.real[i])
    }

    /// Timetable.getArrivalTime of a stop on the map (index into `real`): its departure if
    /// the timetable gives no arrival.
    pub fn real_arrival(&self, i: usize) -> f64 {
        let stop = self.real_stop(i);
        self.offset() + stop.arrival.unwrap_or(stop.departure)
    }

    /// Timetable.getFirstArrivalTime, in minutes after midnight.
    pub fn first_arrival(&self) -> f64 {
        match self.stops.first().and_then(|s| s.arrival) {
            Some(a) => self.offset() + a,
            None => self.departure_time,
        }
    }

    /// How many days after this trip's a trip that follows it belongs to: a trip's times count from
    /// the midnight of its own day.
    pub fn days_until(&self, next: &Timetable) -> i64 {
        let Some(last) = self.stops.get(self.last_index()) else { return 0 };
        let ends = self.offset() + last.arrival.unwrap_or(last.departure);
        ((ends - LINK_SLACK - next.first_arrival()) / 1440.0).ceil().max(0.0) as i64
    }

    /// The game's Timetable:getLatestUniqueId() without its date prefix: first station and
    /// first arrival, last station (lastStopIndex) and its departure, in minutes of the day.
    pub fn game_key(&self) -> String {
        let Some(first) = self.stops.first() else { return String::new() };
        let last_index = (self.last_stop_index.filter(|&i| i != 0).unwrap_or(self.stops.len() as i64) as usize)
            .min(self.stops.len())
            .max(1);
        let last = &self.stops[last_index - 1];
        let first_time = self.first_arrival();
        let last_time = self.offset() + last.departure;
        format!(
            "{}:{:04}_{}:{:04}{}",
            first.station,
            first_time.trunc() as i64,
            last.station,
            last_time.trunc() as i64,
            if self.is_service_run { "_SR" } else { "" }
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct Composition {
    pub length: Option<f64>,
    pub vmax: Option<f64>,
    /// s from the closing warning until all doors are closed
    pub door_time: f64,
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

impl GameData {
    pub fn load(path: &Path) -> Result<GameData, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let text = text.trim_start_matches('\u{feff}');
        let v: Value = serde_json::from_str(text).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::from_value(&v, path.display().to_string())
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
        let stop_lists = obj_get(v, "stopLists").and_then(|s| s.as_object());
        let mut track_stations: HashMap<&str, &str> = HashMap::new();
        for (name, station) in obj_get(v, "stations").and_then(|s| s.as_object()).into_iter().flatten() {
            if let Some(tracks) = obj_get(station, "detectorStation").and_then(|d| as_str(obj_get(d, "$station"))) {
                track_stations.insert(name, tracks);
            }
        }
        let mut timetables = HashMap::new();
        if let Some(m) = obj_get(v, "timetables").and_then(|t| t.as_object()) {
            for (k, t) in m {
                if let Ok(id) = k.parse::<i64>() {
                    let mut timetable = Timetable::parse(id, t, stop_lists);
                    for stop in &mut timetable.stops {
                        if let Some(tracks) = track_stations.get(stop.station.as_str()) {
                            stop.track_station = tracks.to_string();
                        }
                    }
                    timetables.insert(id, Arc::new(timetable));
                }
            }
        }
        let ids = |val: Option<&Value>| -> Vec<i64> {
            arr(val).iter().filter_map(|i| as_i64(Some(i))).filter(|i| timetables.contains_key(i)).collect()
        };
        let schedule = ids(obj_get(v, "schedule"));
        let mut day_plans = HashMap::new();
        if let Some(m) = obj_get(v, "dayPlans").and_then(|t| t.as_object()) {
            for (k, list) in m {
                if let Ok(day) = k.parse::<i64>() {
                    day_plans.insert(day, ids(Some(list)));
                }
            }
        }
        let mut calendar_first = 0;
        let mut calendar = Vec::new();
        let mut dated_plans = HashMap::new();
        if let Some(cal) = obj_get(v, "calendar").filter(|c| c.is_object()) {
            calendar_first = as_str(obj_get(cal, "first"))
                .and_then(dates::parse_iso)
                .ok_or_else(|| "game data: calendar without a valid first date".to_string())?;
            calendar = arr(obj_get(cal, "days")).iter().map(|k| as_i64(Some(k)).unwrap_or(0).max(0) as u32).collect();
            if let Some(m) = obj_get(cal, "plans").and_then(|t| t.as_object()) {
                for (k, list) in m {
                    if let Ok(n) = k.parse::<u32>() {
                        dated_plans.insert(n, ids(Some(list)));
                    }
                }
            }
        }
        let compositions = obj_get(v, "compositions")
            .and_then(|c| c.as_object())
            .map(|m| {
                m.iter()
                    .map(|(k, c)| {
                        let door_time = door_time(arr(obj_get(c, "vehicles")).iter().filter_map(|v| v.as_str()));
                        (k.clone(), Composition { length: as_f64(obj_get(c, "length")), vmax: as_f64(obj_get(c, "vmax")), door_time })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let composition_draws = obj_get(v, "compositionDraws")
            .and_then(|c| c.as_object())
            .map(|m| m.iter().map(|(k, d)| (k.clone(), Draw::parse_list(Some(d)))).collect());
        let mut interlocking_routes = Vec::new();
        let mut interlocking_count = 0;
        let mut interlocking_upgrades = HashSet::new();
        let mut interlocking_types = HashMap::new();
        let mut direction_blocks = Vec::new();
        let mut detours = Vec::new();
        if let Some(m) = obj_get(v, "interlockings").and_then(|t| t.as_object()) {
            let mut names: Vec<&String> = m.keys().collect();
            names.sort();
            interlocking_count = names.len();
            for name in names {
                if truthy(obj_get(&m[name], "aspectUpgrade")) {
                    interlocking_upgrades.insert(name.clone());
                }
                for block in arr(obj_get(&m[name], "directionBlocks")) {
                    let markers: Vec<String> = arr(obj_get(block, "markers")).iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                    if !markers.is_empty() {
                        direction_blocks.push(markers);
                    }
                }
                detours.extend(arr(obj_get(&m[name], "detours")).iter().filter_map(Detour::parse));
                if let Some(kind) = as_f64(obj_get(&m[name], "interlockingType")) {
                    interlocking_types.insert(name.clone(), kind as usize);
                }
                for route in arr(obj_get(&m[name], "routes")) {
                    interlocking_routes.push((name.clone(), route.clone()));
                }
            }
        }
        // the game reads it only where the map has no interlocking (ControlCenter.setupInterlocking)
        let max_blocks_ahead = obj_get(v, "map")
            .and_then(|m| obj_get(m, "simpleInterlockingConfig"))
            .filter(|c| c.is_object() && interlocking_count == 0)
            .map(|c| as_i64(obj_get(c, "maxBlocksAhead")).unwrap_or(DEFAULT_MAX_BLOCKS_AHEAD).max(0) as usize);
        let map_plugin = obj_get(v, "mapPlugin").and_then(|p| {
            Some((as_str(obj_get(p, "kind"))?.to_string(), as_str(obj_get(p, "name"))?.to_string()))
        });
        let full_names = obj_get(v, "stations")
            .and_then(|s| s.as_object())
            .map(|m| m.iter().filter_map(|(k, s)| Some((k.clone(), as_str(obj_get(s, "nameFull"))?.to_string()))).collect())
            .unwrap_or_default();
        Ok(GameData {
            source,
            unknown_settings: crate::settings::unknown_settings(v),
            full_names,
            map_name: as_str(obj_get(v, "mapName")).unwrap_or("").to_string(),
            imported_at: obj_get(v, "importedAt").map(value_text).unwrap_or_default(),
            station_names: obj_get(v, "stations")
                .and_then(|s| s.as_object())
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default(),
            timetables,
            schedule,
            day_plans,
            calendar_first,
            calendar,
            dated_plans,
            compositions,
            composition_draws,
            interlocking_system: obj_get(v, "interlockingSystem").cloned().unwrap_or(Value::Null),
            interlocking_routes,
            interlocking_upgrades,
            interlocking_types,
            direction_blocks,
            detours,
            interlocking_count,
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
            if t.source_id.and_then(|s| by_id.get(&s)).is_some_and(|s| all || s.continues) {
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
                cur = c.followup_id.filter(|_| all || c.continues).and_then(|f| by_id.get(&f).copied());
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
