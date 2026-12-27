//! Speed limit a main signal shows for a route, for any map.
//!
//! As in the game: a train passing a main signal
//! takes the signal's speed limit (TrainComposition speed limit type Signal) until the
//! next main signal: lower at once, higher once the whole train has passed
//! (BaseSignal.onTrainHasPassed). MainSignal.getSpeedLimit is the timetable speed limit,
//! else the speed of the aspect shown, 0 at stop.
//!
//! Which aspect a signal shows for a route, and with which speed, is up to the signal's own
//! script (its onRouteSet): every map and mod has its own rules. So the server does not
//! copy those rules: the map export asks each route signal in the game
//! (MPX_MapExport.probeRouteSpeeds) and stores its answers in `routeSpeeds` (see
//! mapdata::RouteSpeeds). Here the route's signal speed and interlocking route are worked
//! out as the game does (RouteSection.getSignalSpeedLimit,
//! InterlockingManager._findMatchingRoute, the same on every map) and looked up in those
//! answers. The timetable speed limit of the stop a route leads to is applied on top by
//! traffic.rs.
//!
//! On sight (RouteSection.getRequiresOnSight) most signals show another aspect. Whether a route
//! always is, is in the export too (Route::on_sight: its target or a marker on it says so);
//! for a stop that asks for it, traffic.rs says so. Where a signal would stay at stop on sight
//! (some of Hamburg's show their yellow stop aspect), the game's trains could not leave: the
//! server lets them go with the speed they'd have otherwise.
//!
//! Without probe data (map exported before the probe existed) the core rules apply: the
//! interlocking aspect's speed, else the route's signal speed, else no limit.
//!
//! Which interlocking route gives the aspect (`choose`) follows the game's aspect check:
//! the first one whose target can be reached *as the switches are set now* on a free way,
//! whether or not the train goes there (Fehrbelliner Platz: with the switches behind the
//! platform still set to the free siding, a train that only runs into the platform gets the
//! siding's Hp3, 25 km/h). The server chooses once, when it announces the
//! route, and tells the clients (ROUTE_SET aspectRoute), so all show the same.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::routing::{Piece, Pos, Router, Switches};

use crate::gamedata::GameData;
use crate::json::{arr, as_str, obj_get};
use crate::mapdata::{MapData, Route, RouteSpeeds, Shown, Signal};

/// InterlockingManager.MATCH_LOOKAHEAD_SECTIONS
pub const MATCH_LOOKAHEAD_SECTIONS: usize = 4;
pub const NO_LIMIT: f64 = 999.0;
const SIGNAL_SPEED_CHANNEL: &str = "SpeedLimit_Signal";
/// m: InterlockingManager.CLEAR_UNTIL_EXTENSION
const CLEAR_UNTIL_EXTENSION: f64 = 500.0;
/// segments: InterlockingManager.APPROACH_HOP_LIMIT
const HOP_LIMIT: usize = 100;

fn pieces(router: &Router, way: &[Piece]) -> Vec<Piece> {
    way.iter().filter(|p| p.2 > p.1).map(|&(seg, lo, hi)| router.canonical_piece(seg, lo, hi)).collect()
}

#[derive(Debug, Clone)]
struct IlRoute {
    name: String,
    from: Vec<String>,
    target: Option<String>,
    via: Vec<String>,
    free_until: Option<String>,
    aspect: Option<String>,
    upgrade: bool,
    /// its aspect also shows with a train on the way to the target
    allow_occupied: bool,
    /// not for trains with one of these destinations, in lower case
    not_for: Vec<String>,
}

/// The interlocking route a signal takes its aspect from.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub route: String,
    pub aspect: Option<String>,
    /// chosen again when the train's next route is set (aspectUpgrade)
    pub upgrade: bool,
}

#[derive(Debug, Default, Clone)]
pub struct SpeedStats {
    pub interlocking: u64,
    pub signal_speed: u64,
    pub free: u64,
    pub on_sight: u64,
    pub unprobed: u64,
}

pub struct SignalSpeeds {
    map: Arc<MapData>,
    routes_by_signal: HashMap<String, Vec<IlRoute>>,
    /// signals and markers by name
    by_name: HashMap<String, usize>,
    pub unprobed: usize,
    pub route_signals: usize,
    pub stats: SpeedStats,
}

pub fn limit(v: Option<f64>) -> Option<f64> {
    v.filter(|v| *v > 0.0 && *v < NO_LIMIT)
}

/// The limit of an aspect that lets a train pass.
fn proceeds(shown: Option<&Shown>) -> Option<f64> {
    shown.map(|s| s.1.unwrap_or(NO_LIMIT)).filter(|v| *v > 0.0)
}

fn texts(route: &Value, key: &str) -> Vec<String> {
    arr(obj_get(route, key)).iter().filter_map(|v: &Value| v.as_str().map(str::to_string)).collect()
}

/// As Interlocking._resolveRoute names it.
fn route_name(route: &Value, signal: &str) -> String {
    let text = |key: &str| as_str(obj_get(route, key));
    text("name").map(str::to_string).unwrap_or_else(|| {
        format!("{signal}-{}", text("target").or(text("aspect")).unwrap_or(""))
    })
}

impl SignalSpeeds {
    pub fn new(map: Arc<MapData>, data: Option<&GameData>) -> Self {
        let mut routes_by_signal: HashMap<String, Vec<IlRoute>> = HashMap::new();
        if let Some(data) = data {
            for (interlocking, route) in &data.interlocking_routes {
                if let Some(sig) = as_str(obj_get(route, "signal")) {
                    routes_by_signal.entry(sig.to_string()).or_default().push(IlRoute {
                        name: route_name(route, sig),
                        from: texts(route, "from"),
                        target: as_str(obj_get(route, "target")).map(str::to_string),
                        via: texts(route, "via"),
                        free_until: as_str(obj_get(route, "freeUntil")).map(str::to_string),
                        aspect: as_str(obj_get(route, "aspect")).map(str::to_string),
                        upgrade: data.interlocking_upgrades.contains(interlocking),
                        allow_occupied: obj_get(route, "allowOccupied").and_then(|b| b.as_bool()) == Some(true),
                        not_for: super::clearance::excluded_destinations(route),
                    });
                }
            }
        }
        let route_signals: Vec<&Signal> = map.signals.iter().filter(|s| !s.routes.is_empty()).collect();
        let unprobed = route_signals.iter().filter(|s| s.route_speeds.is_none()).count();
        let n = route_signals.len();
        let by_name = map.signals.iter().enumerate().filter_map(|(i, s)| Some((s.name.clone()?, i))).collect();
        Self { map: map.clone(), routes_by_signal, by_name, unprobed, route_signals: n, stats: SpeedStats::default() }
    }

    /// Does an interlocking have routes for this signal?
    pub fn in_interlocking(&self, sig: &Signal) -> bool {
        sig.name.as_ref().is_some_and(|name| self.routes_by_signal.contains_key(name))
    }

    /// The first interlocking route of `sig` that fits, as InterlockingManager.
    /// _findMatchingRoute does for an aspect; None: the signal has none.
    /// `switches`: with those of the train's route from the signal set,
    /// `came_from`: names of the signals of the train's routes before this one (`from`),
    /// `destination`: the train's (GameData::destination), if any route asks for it,
    /// `authority`: metres from the signal to the end of the train's routes so far,
    /// `is_free`: no other train on these pieces or with a route over them.
    #[allow(clippy::too_many_arguments)]
    pub fn choose(
        &self,
        router: &Router,
        switches: &Switches,
        sig: &Signal,
        came_from: &[String],
        destination: Option<&str>,
        authority: f64,
        is_free: &dyn Fn(&[Piece]) -> bool,
    ) -> Option<Choice> {
        let from = (sig.segment?, sig.distance);
        let route = self.routes_by_signal.get(sig.name.as_deref()?)?.iter().find(|route| {
            if !route.from.is_empty() && !route.from.iter().any(|f| came_from.contains(f)) {
                return false;
            }
            if let Some(target) = &route.target {
                // _isTargetFree
                match self.way_to(router, switches, from, target) {
                    Some((_, way)) if self.vias_on(&route.via, &way) && (route.allow_occupied || is_free(&pieces(router, &way))) => {}
                    _ => return false,
                }
            }
            if let Some(marker) = &route.free_until {
                // _isPathFreeUntil: a marker the train's routes don't come near is not asked
                if let Some((length, way)) = self.way_to(router, switches, from, marker) {
                    if length - authority <= CLEAR_UNTIL_EXTENSION && !is_free(&pieces(router, &way)) {
                        return false;
                    }
                }
            }
            !destination.is_some_and(|d| route.not_for.iter().any(|x| x == d))
        })?;
        Some(Choice { route: route.name.clone(), aspect: route.aspect.clone(), upgrade: route.upgrade })
    }

    /// The way to a signal or marker as the switches are set: (length, (segment, from, to) in driving
    /// order). Markers count in both directions of the track.
    fn way_to(&self, router: &Router, switches: &Switches, from: Pos, name: &str) -> Option<(f64, Vec<Piece>)> {
        let target = &self.map.signals[*self.by_name.get(name)?];
        let to = (target.segment?, target.distance);
        let mut best = switches.way(from, to, HOP_LIMIT);
        if target.routes.is_empty() {
            if let Some(back) = router.reverse(to.0) {
                if let Some(other) = switches.way(from, (back, router.length(back) - to.1), HOP_LIMIT) {
                    if best.as_ref().is_none_or(|b| other.0 < b.0) {
                        best = Some(other);
                    }
                }
            }
        }
        let (length, segments) = best?;
        let mut left = length;
        let mut way = Vec::with_capacity(segments.len());
        for (k, &seg) in segments.iter().enumerate() {
            let lo = if k == 0 { from.1 } else { 0.0 };
            let hi = router.length(seg).min(lo + left);
            left -= hi - lo;
            way.push((seg, lo, hi));
        }
        Some((length, way))
    }

    /// InterlockingManager._findRouteTargetOnPath: the vias on the way, in their order.
    fn vias_on(&self, vias: &[String], way: &[Piece]) -> bool {
        let mut next = 0;
        for &(seg, lo, hi) in way {
            for &i in self.map.signals_by_segment.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                let s = &self.map.signals[i];
                if next < vias.len() && lo < s.distance && s.distance < hi && s.name.as_ref() == Some(&vias[next]) {
                    next += 1;
                }
            }
        }
        next == vias.len()
    }

    /// RouteSection.getSignalSpeedLimit: lowest signal speed along the route section.
    fn route_signal_speed(&self, section: &[usize]) -> Option<f64> {
        let mut speed: Option<f64> = None;
        for &i in section {
            let s = &self.map.signals[i];
            if let Some(v) = s.signal_speed_limit {
                if v > 0.0 && v < NO_LIMIT && !s.shunting_only {
                    speed = Some(speed.map_or(v, |x| x.min(v)));
                }
            }
        }
        speed
    }

    /// The track's own signal speed along a route, in either direction
    /// (ControlCenter.getSpeedLimitForPath: channel SpeedLimit_Signal, 0 for none).
    fn track_signal_speed(&self, sig: &Signal, route: Option<&Route>) -> Option<f64> {
        let route = route?;
        let mut lowest: Option<f64> = None;
        for (i, id) in route.segments.iter().enumerate() {
            let Some(segment) = self.map.segments.get(id) else { continue };
            let lo = if i == 0 { sig.distance } else { 0.0 };
            let hi = if i + 1 == route.segments.len() { route.target_distance.unwrap_or(segment.length) } else { segment.length };
            let back = segment.reverse.and_then(|r| self.map.segments.get(&r)).map(|r| (r, segment.length - hi, segment.length - lo));
            for (segment, lo, hi) in [Some((segment, lo, hi)), back].into_iter().flatten() {
                let Some(channel) = segment.channels.get(SIGNAL_SPEED_CHANNEL) else { continue };
                lowest = channel.min_between(lo, hi).into_iter().chain(lowest).reduce(f64::min);
            }
        }
        lowest.filter(|v| *v < NO_LIMIT)
    }

    /// The limit a probed signal shows for a route signal speed (None: no route speed).
    /// Between probed speeds the next higher one decides the aspect; where the signal
    /// passed the probed speed on as its limit, it passes this one on too.
    pub fn lookup(probe: &RouteSpeeds, speed: Option<f64>) -> Option<f64> {
        let free = || probe.free.as_ref().and_then(|f| f.1);
        let Some(speed) = speed else { return free() };
        let rows = &probe.speeds;
        if rows.is_empty() {
            return free();
        }
        if let Some(r) = rows.iter().find(|r| r.0 == speed) {
            return r.2;
        }
        let r = rows
            .iter()
            .filter(|r| r.0 >= speed)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .or_else(|| rows.iter().max_by(|a, b| a.0.total_cmp(&b.0)))
            .unwrap();
        if r.2 == Some(r.0) {
            Some(speed)
        } else {
            r.2
        }
    }

    /// The limit a signal shows for a train on sight, None: it stays at stop, or isn't known.
    pub fn on_sight_limit(sig: &Signal) -> Option<f64> {
        proceeds(sig.route_speeds.as_ref()?.on_sight.as_ref())
    }

    /// Main signals and markers between the ends of a signal's route (1-based index;
    /// RouteSection.signalsAlongRoute).
    pub fn signals_on_route(&self, signal: usize, route_index: usize) -> Vec<usize> {
        let sig = &self.map.signals[signal];
        let Some(route) = route_index.checked_sub(1).and_then(|i| sig.routes.get(i)) else { return vec![] };
        let target = route.target.as_ref().and_then(|t| self.map.signal_index.get(t)).copied();
        let mut section = Vec::new();
        for (i, &seg) in route.segments.iter().enumerate() {
            let last = i + 1 == route.segments.len();
            for &s in self.map.signals_by_segment.get(&seg).map_or(&[][..], |v| v) {
                let at = self.map.signals[s].distance;
                let behind_start = i > 0 || at > sig.distance;
                let before_end = !last || route.target_distance.is_none_or(|end| at < end);
                if s != signal && Some(s) != target && behind_start && before_end {
                    section.push(s);
                }
            }
        }
        section
    }

    /// The aspect a signal shows for its route `route_index` (1-based) over the signals and
    /// markers in `section`; None: not known from the export. As `speeds`.
    pub fn shown_aspect<'a>(&self, sig: &'a Signal, route_index: usize, section: &[usize], aspect: Option<&'a str>, on_sight: bool) -> Option<&'a str> {
        let probe = sig.route_speeds.as_ref()?;
        if let Some(aspect) = aspect.filter(|a| probe.interlocking_limit(a).is_some()) {
            return Some(aspect);
        }
        let route = route_index.checked_sub(1).and_then(|i| sig.routes.get(i));
        let special = if on_sight { probe.on_sight.as_ref() } else { route.and_then(|r| r.on_sight.as_ref()) };
        if let Some(shown) = special {
            return Some(&shown.0);
        }
        let free = || probe.free.as_ref().map(|f| f.0.as_str());
        let speed = self.route_signal_speed(section).into_iter().chain(self.track_signal_speed(sig, route)).reduce(f64::min);
        let Some(speed) = speed else { return free() };
        let next = probe.speeds.iter().filter(|r| r.0 >= speed).min_by(|a, b| a.0.total_cmp(&b.0));
        next.or_else(|| probe.speeds.iter().max_by(|a, b| a.0.total_cmp(&b.0))).map(|r| r.1.as_str()).or_else(free)
    }

    /// (speed, one_block): the speed (km/h) the signal shows for its route `route_index`
    /// (1-based) with the train's `path` ahead (signals after `sig`), and for a self-block
    /// signal the speed it shows with only one free block ahead, else the same speed.
    /// `aspect`: of the interlocking route chosen for it. `on_sight`: the train's stop asks for it.
    pub fn speeds(&mut self, sig: &Signal, route_index: usize, path: &[usize], aspect: Option<&str>, on_sight: bool) -> (Option<f64>, Option<f64>) {
        let probe = sig.route_speeds.as_ref();
        if let Some(aspect) = aspect {
            // an interlocking route: no self-block aspect (getInterlockingAspect ~= nil)
            if let Some(p) = probe {
                if let Some(v) = p.interlocking_limit(aspect) {
                    self.stats.interlocking += 1;
                    let v = limit(v);
                    return (v, v);
                }
            } else if let Some(v) = sig.aspect_speed(aspect) {
                self.stats.interlocking += 1;
                let v = limit(v);
                return (v, v);
            }
        }
        let route = route_index.checked_sub(1).and_then(|i| sig.routes.get(i));
        let shown = if on_sight { Self::on_sight_limit(sig) } else { route.and_then(|r| proceeds(r.on_sight.as_ref())) };
        if let Some(v) = shown {
            self.stats.on_sight += 1;
            return (limit(Some(v)), limit(Some(v)));
        }
        // the route section: signals up to the route's target
        let target = route.and_then(|r| r.target.clone());
        let mut section = Vec::new();
        for &i in path {
            section.push(i);
            if Some(&self.map.signals[i].id) == target.as_ref() {
                break;
            }
        }
        let signal_speed = self.route_signal_speed(&section).into_iter().chain(self.track_signal_speed(sig, route)).reduce(f64::min);
        let Some(probe) = probe else {
            self.stats.unprobed += 1;
            let v = limit(signal_speed);
            return (v, v);
        };
        if signal_speed.is_some() {
            self.stats.signal_speed += 1;
        } else {
            self.stats.free += 1;
        }
        let v = limit(Self::lookup(probe, signal_speed));
        if sig.auto_block {
            if let Some(one) = &probe.one_block {
                return (v, limit(Self::lookup(one, signal_speed)));
            }
        }
        (v, v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin_like() -> RouteSpeeds {
        let mut speeds = Vec::new();
        for v in [10.0f64, 15.0, 20.0, 25.0, 30.0, 35.0, 40.0, 45.0, 50.0, 60.0, 70.0, 80.0, 120.0] {
            let (a, l) = if v <= 25.0 {
                ("Hp3", v)
            } else if v <= 40.0 {
                ("Hp2", v)
            } else {
                ("Hp1", v.min(70.0))
            };
            speeds.push((v, a.to_string(), Some(l)));
        }
        RouteSpeeds { free: Some(("Hp1".into(), Some(70.0))), speeds, interlocking: vec![], one_block: None, on_sight: None }
    }

    #[test]
    fn lookup() {
        let p = berlin_like();
        assert_eq!(SignalSpeeds::lookup(&p, None), Some(70.0));
        assert_eq!(SignalSpeeds::lookup(&p, Some(25.0)), Some(25.0));
        assert_eq!(SignalSpeeds::lookup(&p, Some(55.0)), Some(55.0)); // between 50 and 60: passed on
        assert_eq!(SignalSpeeds::lookup(&p, Some(100.0)), Some(70.0)); // the 120 row caps at 70
        assert_eq!(SignalSpeeds::lookup(&p, Some(200.0)), Some(70.0)); // above all rows: the highest
    }
}
