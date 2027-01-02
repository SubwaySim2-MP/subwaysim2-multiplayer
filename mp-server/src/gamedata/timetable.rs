//! Timetables and their stops, as the export has them, and detours.

use serde_json::{Map, Value};

use super::VIRTUAL_PLATFORM;
use crate::json::{arr, as_f64, as_i64, as_str, obj_get, truthy};

const DEFAULT_PASS_BY_SPEED: f64 = 20.0;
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
    pub(super) fn parse(v: &Value) -> Option<Detour> {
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
    /// the train couples the unit that stands here, unless it is longer than this (m)
    pub couple_standing: bool,
    pub coupling_max_length: Option<f64>,
    /// so many units at the front stay here, unless the train is no longer than this (m)
    pub uncouple_front_units: usize,
    pub uncoupling_min_length: Option<f64>,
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
            couple_standing: truthy(obj_get(v, "coupleStanding")),
            coupling_max_length: as_f64(obj_get(v, "couplingMaxLength")),
            uncouple_front_units: as_i64(obj_get(v, "uncoupleFrontUnits")).map_or(0, |n| n.max(0) as usize),
            uncoupling_min_length: as_f64(obj_get(v, "uncouplingMinLength")),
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
pub(super) fn value_text(v: &Value) -> String {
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
    pub(super) fn parse(id: i64, v: &Value, stop_lists: Option<&Map<String, Value>>) -> Timetable {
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
    pub(super) fn last_index(&self) -> usize {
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
    pub(super) fn keeps_passengers_for(&self, next: &Timetable) -> bool {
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
