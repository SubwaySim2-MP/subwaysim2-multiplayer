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
//! Without probe data (map exported before the probe existed) the core rules apply: the
//! interlocking aspect's speed, else the route's signal speed, else no limit.
//!
//! Not modelled: interlocking routes with `from`, target free checks (the dispatcher only
//! sets routes into free track anyway), excludeDestinations.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::gamedata::GameData;
use crate::json::{arr, as_str, obj_get, truthy};
use crate::mapdata::{MapData, RouteSpeeds, Signal};

/// InterlockingManager.MATCH_LOOKAHEAD_SECTIONS
pub const MATCH_LOOKAHEAD_SECTIONS: usize = 4;
pub const NO_LIMIT: f64 = 999.0;

#[derive(Debug, Clone)]
struct IlRoute {
    from: bool,
    target: Option<String>,
    via: Vec<String>,
    aspect: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct SpeedStats {
    pub interlocking: u64,
    pub signal_speed: u64,
    pub free: u64,
    pub unprobed: u64,
}

pub struct SignalSpeeds {
    map: Arc<MapData>,
    routes_by_signal: HashMap<String, Vec<IlRoute>>,
    pub unprobed: usize,
    pub route_signals: usize,
    pub stats: SpeedStats,
}

pub fn limit(v: Option<f64>) -> Option<f64> {
    v.filter(|v| *v > 0.0 && *v < NO_LIMIT)
}

impl SignalSpeeds {
    pub fn new(map: Arc<MapData>, data: Option<&GameData>) -> Self {
        let mut routes_by_signal: HashMap<String, Vec<IlRoute>> = HashMap::new();
        if let Some(data) = data {
            for (_, route) in &data.interlocking_routes {
                if let Some(sig) = as_str(obj_get(route, "signal")) {
                    routes_by_signal.entry(sig.to_string()).or_default().push(IlRoute {
                        from: truthy(obj_get(route, "from")),
                        target: as_str(obj_get(route, "target")).map(str::to_string),
                        via: arr(obj_get(route, "via")).iter().filter_map(|v: &Value| v.as_str().map(str::to_string)).collect(),
                        aspect: as_str(obj_get(route, "aspect")).map(str::to_string),
                    });
                }
            }
        }
        let route_signals: Vec<&Signal> = map.signals.iter().filter(|s| !s.routes.is_empty()).collect();
        let unprobed = route_signals.iter().filter(|s| s.route_speeds.is_none()).count();
        let n = route_signals.len();
        Self { map: map.clone(), routes_by_signal, unprobed, route_signals: n, stats: SpeedStats::default() }
    }

    /// InterlockingManager._findRouteTargetOnPath on signal names.
    fn target_on_path(route: &IlRoute, names: &[Option<&str>]) -> bool {
        let mut next_via = 0;
        for name in names {
            if next_via < route.via.len() && *name == Some(route.via[next_via].as_str()) {
                next_via += 1;
            } else if name.is_some() && *name == route.target.as_deref() && next_via >= route.via.len() {
                return true;
            }
        }
        false
    }

    /// Aspect name of the first interlocking route of `sig` that fits the path, else None.
    pub fn interlocking_aspect(&self, sig: &Signal, path: &[usize]) -> Option<String> {
        let routes = self.routes_by_signal.get(sig.name.as_deref()?)?;
        let names: Vec<Option<&str>> = path.iter().map(|&i| self.map.signals[i].name.as_deref()).collect();
        for route in routes {
            if route.from {
                continue;
            }
            if route.target.is_none() || Self::target_on_path(route, &names) {
                return route.aspect.clone();
            }
        }
        None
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

    /// (speed, one_block): the speed (km/h) the signal shows for its route `route_index`
    /// (1-based) with the train's `path` ahead (signals after `sig`), and for a self-block
    /// signal the speed it shows with only one free block ahead, else the same speed.
    pub fn speeds(&mut self, sig: &Signal, route_index: usize, path: &[usize]) -> (Option<f64>, Option<f64>) {
        let probe = sig.route_speeds.as_ref();
        if let Some(aspect) = self.interlocking_aspect(sig, path) {
            // an interlocking route: no self-block aspect (getInterlockingAspect ~= nil)
            if let Some(p) = probe {
                if let Some(v) = p.interlocking_limit(&aspect) {
                    self.stats.interlocking += 1;
                    let v = limit(v);
                    return (v, v);
                }
            } else if let Some(v) = sig.aspect_speed(&aspect) {
                self.stats.interlocking += 1;
                let v = limit(v);
                return (v, v);
            }
        }
        // the route section: signals up to the route's target
        let target = if route_index >= 1 && route_index <= sig.routes.len() {
            sig.routes[route_index - 1].target.clone()
        } else {
            None
        };
        let mut section = Vec::new();
        for &i in path {
            section.push(i);
            if Some(&self.map.signals[i].id) == target.as_ref() {
                break;
            }
        }
        let signal_speed = self.route_signal_speed(&section);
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
        RouteSpeeds { free: Some(("Hp1".into(), Some(70.0))), speeds, interlocking: vec![], one_block: None }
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
