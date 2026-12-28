//! What the map and the game data say about signals, limits and routes, worked out once: it
//! doesn't change while the traffic runs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::motion::{LimitKind, SignLimit};
use super::{INDEPENDENT, ROUTE_SET_MARGIN};
use crate::gamedata::GameData;
use crate::json::{as_f64, as_str, obj_get};
use crate::mapdata::{MapData, SegId, Signal};
use crate::world::clearance::Clearance;
use crate::world::crossings::Crossings;
use crate::world::selfblock::SelfBlock;
use crate::world::signalspeed::SignalSpeeds;

const AUTO_BLOCK_RELEASE: f64 = 1.0; // s: InterlockingManager.AUTO_BLOCK_RELEASE_TIME

pub struct Layout {
    /// main signals with routes, by directed segment: (distance, signal index)
    pub(super) route_signals: HashMap<SegId, Vec<(f64, usize)>>,
    /// places of the signals where a route can end (canTerminateRoute), by segment
    pub(super) end_signals: HashMap<SegId, Vec<f64>>,
    /// places of the login triggers, by segment (LoginTrigger)
    pub(super) logins: HashMap<SegId, Vec<f64>>,
    pub(super) sign_limits: HashMap<SegId, Vec<SignLimit>>,
    /// signals and markers by name
    pub(super) signal_names: HashMap<String, usize>,
    /// track that ends without routes: trains set the switch behind it themselves
    pub(super) independent: HashSet<SegId>,
    pub signal_speeds: SignalSpeeds,
    pub(super) clearance: Clearance,
    pub(super) crossings: Crossings,
    pub(super) self_block: SelfBlock,
    /// s from giving a route until the clients show it
    pub route_set_time: f64,
    /// minutes the game keeps a route locked behind a train, per signal
    pub(super) release_times: Vec<f64>,
    /// (station, platform) where some timetable lets passengers on
    pub passenger_platforms: HashSet<(String, String)>,
}

impl Layout {
    pub(super) fn new(map: &Arc<MapData>, data: &GameData) -> Self {
        let has_routes = |s: &Signal| !s.routes.is_empty();
        let place = |_, s: &Signal| s.distance;
        let profiles = profiles(data);
        Self {
            route_signals: by_segment(map, has_routes, |i, s| (s.distance, i), |a, b| a.0.total_cmp(&b.0)),
            end_signals: by_segment(map, |s| s.terminates_route || has_routes(s), place, f64::total_cmp),
            logins: by_segment(map, Signal::is_login, place, f64::total_cmp),
            // at one place the end of a limit (999, at once) comes before the new one, which so
            // stays. The game sorts by distance only; it does so in the one place there is (after
            // Berlin's Schlesisches Tor)
            sign_limits: by_segment(map, |s| s.is_speed_sign() || s.is_signal_board(), |_, s| sign_limit(s), |a, b| {
                a.distance.total_cmp(&b.distance).then(b.limit.total_cmp(&a.limit))
            }),
            signal_names: map.signals.iter().enumerate().filter_map(|(i, s)| Some((s.name.clone()?, i))).collect(),
            independent: map.segments.values().filter(|s| s.operation_mode(s.length - 0.01) == Some(INDEPENDENT)).map(|s| s.id).collect(),
            signal_speeds: SignalSpeeds::new(map.clone(), Some(data)),
            clearance: Clearance::new(map, data),
            crossings: Crossings::new(map.clone()),
            self_block: SelfBlock::new(map.clone(), &data.interlocking_system),
            route_set_time: route_set_time(&profiles),
            release_times: release_times(map, data, &profiles),
            passenger_platforms: passenger_platforms(data),
        }
    }
}

/// `value` of the wanted signals, by directed segment, in order; without the segments that have none.
fn by_segment<T>(
    map: &MapData,
    wanted: impl Fn(&Signal) -> bool,
    value: impl Fn(usize, &Signal) -> T,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
) -> HashMap<SegId, Vec<T>> {
    let mut out = HashMap::new();
    for (&seg, signals) in &map.signals_by_segment {
        let mut list: Vec<T> = signals.iter().map(|&i| (i, &map.signals[i])).filter(|x| wanted(x.1)).map(|(i, s)| value(i, s)).collect();
        list.sort_by(&order);
        if !list.is_empty() {
            out.insert(seg, list);
        }
    }
    out
}

fn sign_limit(s: &Signal) -> SignLimit {
    SignLimit {
        distance: s.distance,
        limit: s.speed_limit.unwrap_or(0.0),
        kind: match s.limit_type {
            _ if s.is_signal_board() => LimitKind::Signal,
            Some(3) => LimitKind::TempSign,
            _ => LimitKind::Sign,
        },
        immediate: s.immediate_limit,
        supersedes: s.supersedes_limits,
    }
}

/// The interlocking system's profiles, by interlocking type.
fn profiles(data: &GameData) -> Vec<&Value> {
    match obj_get(&data.interlocking_system, "profiles") {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(Value::Object(o)) => o.values().collect(),
        _ => vec![],
    }
}

/// ControlCenter.getRoutingTime: the interlocking profile's routeSettingTime, else 5 s; the slowest
/// profile, as the server does not know each signal's interlocking type.
fn route_set_time(profiles: &[&Value]) -> f64 {
    profiles.iter().filter_map(|p| as_f64(obj_get(p, "routeSettingTime"))).reduce(f64::max).unwrap_or(5.0) + ROUTE_SET_MARGIN
}

/// ControlCenter.getReleaseTime: of the interlocking the signal belongs to, else 5 s.
fn release_times(map: &MapData, data: &GameData, profiles: &[&Value]) -> Vec<f64> {
    let mut by_name: HashMap<&str, f64> = HashMap::new();
    for (interlocking, route) in &data.interlocking_routes {
        let profile = data.interlocking_types.get(interlocking).and_then(|k| profiles.get(k.wrapping_sub(1)));
        if let (Some(signal), Some(time)) = (as_str(obj_get(route, "signal")), profile.and_then(|p| as_f64(obj_get(p, "releaseTime")))) {
            by_name.insert(signal, time);
        }
    }
    let release = |s: &Signal| match s.name.as_deref().and_then(|n| by_name.get(n)) {
        _ if s.auto_block => AUTO_BLOCK_RELEASE,
        Some(&time) => time,
        None => 5.0,
    };
    map.signals.iter().map(|s| release(s) / 60.0).collect()
}

fn passenger_platforms(data: &GameData) -> HashSet<(String, String)> {
    let mut out = HashSet::new();
    // empty runs to and from sidings do not say that their doors stay shut
    for t in data.timetables.values().filter(|t| !t.is_service_run) {
        for s in t.stops.iter().filter(|s| s.open_doors && !s.is_virtual()) {
            for p in s.platform.iter().chain(&s.alt_platforms) {
                out.insert((s.station.clone(), p.clone()));
            }
        }
    }
    out
}
