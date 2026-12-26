//! When the game lets a route be set: the interlocking's rules for clearance.
//!
//! The game sets a train's routes one route section (main signal to main signal) at a time
//! (ControlCenter.updateRouteSectionClearance). A section gets clearance when
//!   * the train's previous section shows its route (RouteSection.canSetNextSection),
//!   * the train reaches its start within `routeSettingMaxETA` minutes (default 4; not for
//!     self-block signals; ControlCenterTrip.allowsClearanceForSection),
//!   * no conflicting section of another train that will come there sooner waits for it
//!     (ControlCenter.hasPrecedenceOverConflicts),
//!   * the interlocking route on the train's path allows it (InterlockingManager.
//!     allowsClearance): the departure signal delay before a departure, direction blocks,
//!     `clearUntil`, `requireFree`, `platformReservation`, and the approach rule: the train
//!     is no further than `approachDistance` (+ what it covers while the route is set) and
//!     fewer than `approachBlocks` main signals away,
//!   * on a map without an interlocking but with a simpleInterlockingConfig (Hamburg): fewer
//!     than `maxBlocksAhead` main signals lie between the train and the section
//!     (SimpleInterlocking.allowsClearance),
//!   * its track is neither occupied nor locked by another train's route
//!     (RouteSection.canSetRoute), locks being released only a moment after the train left.
//!
//! This module holds the data for those rules; traffic.rs applies them.

use std::collections::HashMap;

use serde_json::Value;

use crate::gamedata::GameData;
use crate::json::{arr, as_f64, as_str, obj_get};
use crate::mapdata::MapData;

/// InterlockingManager.MATCH_LOOKAHEAD_SECTIONS
pub const MATCH_LOOKAHEAD_SECTIONS: usize = 4;
/// m: InterlockingManager.APPROACH_OVERRUN_TOLERANCE
pub const APPROACH_OVERRUN: f64 = 50.0;
/// m: InterlockingManager.CLEAR_UNTIL_EXTENSION
pub const CLEAR_UNTIL_EXTENSION: f64 = 500.0;
/// segments: InterlockingManager.CLEAR_UNTIL_HOP_LIMIT
pub const CLEAR_UNTIL_HOPS: usize = 30;
/// minutes: ControlCenterTrip.allowsClearanceForSection
pub const ROUTE_SETTING_MAX_ETA: f64 = 4.0;
/// m/s the game's ETA assumes (RouteSection.getETA: length / 12 / 60)
pub const ETA_SPEED: f64 = 12.0;
/// RouteSection._updateWaitTimer: a stop's waiting time counts once the train is slower (m/s) ...
pub const WAIT_TIMER_SPEED: f64 = 3.333333333333333;
/// ... and on the last part of its route section, of this share of the section's length
pub const WAIT_TIMER_SHARE: f64 = 0.4;
/// ... or this long (m), if that is less
pub const WAIT_TIMER_LENGTH: f64 = 80.0;
/// s: ControlCenter.routeSettingDelayMax (min 0)
pub const ROUTE_SETTING_DELAY_MAX: f64 = 1.5;
/// s: InterlockingManager.AUTO_BLOCK_ROUTING_TIME
const AUTO_BLOCK_ROUTING_TIME: f64 = 0.0;
/// s: ControlCenter.getRoutingTime without an interlocking profile
const DEFAULT_ROUTING_TIME: f64 = 5.0;

#[derive(Debug, Clone)]
pub struct Reservation {
    pub station: String,
    pub platform: String,
    /// minutes
    pub lookahead: f64,
}

/// An interlocking route, with what decides when it may be set.
#[derive(Debug, Clone)]
pub struct Rule {
    pub name: String,
    pub from: Vec<String>,
    pub target: Option<String>,
    pub vias: Vec<String>,
    pub approach_distance: Option<f64>,
    pub approach_blocks: Option<usize>,
    pub clear_until: Option<String>,
    /// (from, to) marker or signal names
    pub require_free: Vec<(String, String)>,
    pub reservation: Option<Reservation>,
    /// s (min, max): math.random(min, max) before the departure
    pub departure_delay: Option<(i64, i64)>,
    /// not for trains with one of these destinations (excludeDestinations), in lower case
    pub not_for: Vec<String>,
}

/// excludeDestinations of an interlocking route, as the game compares them.
pub fn excluded_destinations(route: &Value) -> Vec<String> {
    texts(route, "excludeDestinations").iter().map(|d| d.to_ascii_lowercase()).collect()
}

impl Rule {
    /// Does its target lie on the path, after its vias? `path`: names of the signals and
    /// markers ahead.
    fn leads_over(&self, path: &[&str]) -> bool {
        let Some(target) = &self.target else { return true };
        let mut next = 0;
        for &name in path {
            if next < self.vias.len() && name == self.vias[next] {
                next += 1;
            } else if name == target && next == self.vias.len() {
                return true;
            }
        }
        false
    }
}

pub struct Clearance {
    /// signal name -> its routes in the interlocking's order
    rules: HashMap<String, Vec<Rule>>,
    /// s per signal: ControlCenter.getRoutingTime
    pub routing_time: Vec<f64>,
    /// routes of a train are set one after the other (ControlCenter.getSetsRoutesSequentially)
    pub sequential: bool,
    /// the interlocking system's departure signal delay, s
    pub departure_delay: Option<(i64, i64)>,
    /// direction blocks: their markers
    pub blocks: Vec<Vec<String>>,
    /// SimpleInterlocking.maxBlocksAhead, on maps that use it
    pub max_blocks_ahead: Option<usize>,
}

fn texts(v: &Value, key: &str) -> Vec<String> {
    arr(obj_get(v, key)).iter().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

fn delay(v: Option<&Value>) -> Option<(i64, i64)> {
    let v = v.filter(|d| d.is_object())?;
    let min = as_f64(obj_get(v, "min")).unwrap_or(0.0) as i64;
    let max = as_f64(obj_get(v, "max")).unwrap_or(0.0) as i64;
    Some((min, max.max(min)))
}

impl Clearance {
    pub fn new(map: &MapData, data: &GameData) -> Self {
        let system = &data.interlocking_system;
        let profiles: Vec<&Value> = arr(obj_get(system, "profiles")).iter().collect();
        let profile = |interlocking: &str| data.interlocking_types.get(interlocking).and_then(|k| profiles.get(k.wrapping_sub(1))).copied();
        let mut rules: HashMap<String, Vec<Rule>> = HashMap::new();
        let mut routing_by_name: HashMap<String, f64> = HashMap::new();
        for (interlocking, route) in &data.interlocking_routes {
            let Some(signal) = as_str(obj_get(route, "signal")) else { continue };
            let p = profile(interlocking);
            let from_profile = |key: &str| as_f64(obj_get(route, key)).or_else(|| p.and_then(|p| as_f64(obj_get(p, key))));
            if let Some(time) = p.and_then(|p| as_f64(obj_get(p, "routeSettingTime"))) {
                routing_by_name.insert(signal.to_string(), time);
            }
            let reservation = obj_get(route, "platformReservation").filter(|r| r.is_object()).and_then(|r| {
                Some(Reservation {
                    station: as_str(obj_get(r, "station"))?.to_string(),
                    platform: obj_get(r, "platform").map(|p| match p {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })?,
                    lookahead: as_f64(obj_get(r, "lookahead")).unwrap_or(2.0),
                })
            });
            let name = as_str(obj_get(route, "name")).map(str::to_string).unwrap_or_else(|| {
                let t = as_str(obj_get(route, "target")).or(as_str(obj_get(route, "aspect"))).unwrap_or("");
                format!("{signal}-{t}")
            });
            rules.entry(signal.to_string()).or_default().push(Rule {
                name,
                from: texts(route, "from"),
                target: as_str(obj_get(route, "target")).map(str::to_string),
                vias: texts(route, "via"),
                approach_distance: from_profile("approachDistance"),
                approach_blocks: from_profile("approachBlocks").map(|b| b as usize),
                clear_until: as_str(obj_get(route, "clearUntil")).map(str::to_string),
                require_free: arr(obj_get(route, "requireFree"))
                    .iter()
                    .filter_map(|s| Some((as_str(obj_get(s, "from"))?.to_string(), as_str(obj_get(s, "to"))?.to_string())))
                    .collect(),
                reservation,
                departure_delay: delay(obj_get(route, "departureSignalDelay")),
                not_for: excluded_destinations(route),
            });
        }
        let sequential = data.interlocking_count > 0;
        let routing_time = map
            .signals
            .iter()
            .map(|s| match s.name.as_deref().and_then(|n| routing_by_name.get(n)) {
                _ if s.auto_block && sequential => AUTO_BLOCK_ROUTING_TIME,
                Some(&t) => t,
                None => DEFAULT_ROUTING_TIME,
            })
            .collect();
        let blocks = data.direction_blocks.clone();
        Self { rules, routing_time, sequential, departure_delay: delay(obj_get(system, "departureSignalDelay")), blocks, max_blocks_ahead: data.max_blocks_ahead }
    }

    /// The longest departure signal delay of any route, s.
    pub fn max_departure_delay(&self) -> f64 {
        let routes = self.rules.values().flatten().filter_map(|r| r.departure_delay);
        routes.chain(self.departure_delay).map(|d| d.1 as f64).fold(0.0, f64::max)
    }

    /// The longest approach distance of a signal's routes, m.
    pub fn max_approach(&self, signal: &str) -> Option<f64> {
        self.rules.get(signal)?.iter().map(|r| r.approach_distance).collect::<Option<Vec<f64>>>()?.into_iter().reduce(f64::max)
    }

    pub fn has_rules(&self, signal: &str) -> bool {
        self.rules.contains_key(signal)
    }

    /// The interlocking route of `signal` for a train's path (InterlockingManager.
    /// getRouteForSection: _findMatchingRoute, not an aspect check): the first one the
    /// train came for (`from`, the signals of its routes before) whose target lies on the
    /// path ahead, after its vias, and that isn't excluded for its destination. `path`: names of
    /// the signals and markers ahead.
    pub fn rule(&self, signal: &str, came_from: &[String], path: &[&str], destination: Option<&str>) -> Option<&Rule> {
        self.rules.get(signal)?.iter().find(|r| {
            if !r.from.is_empty() && !r.from.iter().any(|f| came_from.contains(f)) {
                return false;
            }
            r.leads_over(path) && !destination.is_some_and(|d| r.not_for.iter().any(|x| x == d))
        })
    }

    /// Does it depend on the train's destination which route of `signal` it gets?
    pub fn asks_destination(&self, signal: &str) -> bool {
        self.rules.get(signal).is_some_and(|rules| rules.iter().any(|r| !r.not_for.is_empty()))
    }

    /// Does any route of `signal` lead over this path (InterlockingManager._hasRouteForPath)?
    /// A signal without interlocking routes lets every path through.
    pub fn allows(&self, signal: &str, path: &[&str]) -> bool {
        self.rules.get(signal).is_none_or(|rules| rules.iter().any(|r| r.leads_over(path)))
    }
}

/// An interlocking marker: the game triggers it in both directions
/// (InterlockingMarker.addTriggers).
pub fn is_marker(cls: Option<&str>) -> bool {
    cls == Some("InterlockingMarker")
}
