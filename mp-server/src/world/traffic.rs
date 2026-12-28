//! AI traffic on the server: trains run the game's circulations on the exported track.
//!
//! Simplified on purpose:
//! - One train per circulation (a chain of trips the game's dispatching linked). It
//!   appears at the first stop shortly before departure and disappears at the end of the
//!   chain.
//! - Driving is kinematic: accelerate to the allowed speed, brake in time for lower limits,
//!   stop points and the end of the movement authority.
//! - Block dispatcher: a train may only move as far as its movement authority (EOA). The
//!   authority is extended one block at a time, up to the next main signal or stop on its
//!   path, when that stretch is free of every other train's occupancy and reservations.
//!   Reserved pieces are released behind the train's tail.
//! - Signals (M5): when the authority is extended past a main signal, that signal's route
//!   (one of the routes the game's signal pathfinding found, the one that matches the
//!   train's path) is announced (ROUTE_SET). Clients set it in the game's interlocking, so
//!   the signal shows the aspect for it. Routes not passed are cancelled when the path
//!   changes.
//! - Player trains (M4): a player may take over a train standing at a stop. It keeps its
//!   trip, legs, authority and routes here; only its position comes from the player's
//!   reports. Handed back (or the player gone), the AI drives on from where the train is.
//! - Speed limits as the game's AI: the track's SpeedLimit channel under the whole train,
//!   speed limit signs, and the speed of each main signal's route (signalspeed.rs: the
//!   signal's own answer from the map export; from passing the signal until the next
//!   one). Lower limits ahead are braked for; a higher limit applies once the whole train
//!   has passed where it starts. Self-block signals follow the free blocks ahead.
//! - Timetable speed limits: a stop's speedLimit applies to the routes that lead to it, as
//!   the game's trips set it on their route sections (ControlCenterTrip,
//!   RouteSection.setTimetableSpeedLimit): the signal then shows at most that speed
//!   (MainSignal.getSpeedLimit prefers it). Clients get it with the route (ROUTE_SET speed).
//! - Turnarounds: a train whose next leg starts the other way changes ends early in its
//!   dwell, as the game's AI (TrainAIController deactivateCab / walkToOtherCab /
//!   activateCab: 10 s, walking the train's length at 5 km/h, 10 s), and does not leave
//!   before. Clients switch the cabs when the front changes ends.
//! - Departure routes: as the game's interlocking, a train at a stop gets the route out of
//!   the station a random 20-40 s (departureSignalDelay) before its departure. A train
//!   does not pass a main signal before the clients can show its route (routing time).
//! - Stops on the map only: the virtual stops beyond the map edge are left out.
//!
//! All distances in metres, speeds in m/s, times in simulated seconds or minutes.

mod authority;
mod cars;
mod conduct;
mod detours;
mod messages;
mod motion;
mod move_up;
mod planning;
mod players;
mod precedence;
mod signals;
mod spawn;
mod stats;
mod stops;
#[cfg(test)]
mod testing;
mod train;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use mp_proto::Data;
use rand::rngs::StdRng;
use rand::SeedableRng;
use serde_json::Value;

use super::clearance::Clearance;
use super::clock::WorldClock;
use super::crossings::Crossings;
use super::routing::{Pos, Router, Switches};
use super::selfblock::{Occupancy, SelfBlock};
use super::signalspeed::SignalSpeeds;
use crate::gamedata::GameData;
use crate::json::{as_f64, as_str, obj_get};
use crate::mapdata::{MapData, SegId, Signal};

use motion::{LimitKind, SignLimit};
use train::Held;

pub use cars::CarDraw;
pub use conduct::Offence;
pub use planning::NO_WAY;
pub use stats::Stats;
pub use stops::passenger_coeff;
pub use train::{Doors, Leg, Report, RouteEntry, State, StopKey, Train};

pub const KMH: f64 = 1.0 / 3.6;
const ACCEL: f64 = 0.7; // m/s2, as the game's AI (TrainAIController.acceleration)
const BRAKE_MAX: f64 = 1.3; // m/s2, what the controller may use to recover
const DEPARTURE_SIGNAL_RANGE: f64 = 250.0; // m ahead of the stop a signal must be clear to leave
pub const SIGNAL_MARGIN: f64 = 8.5; // stop this far before the end of authority at a signal (TrainAIController._driveRaw)
pub const PLAYER_STOP_TOLERANCE: f64 = 30.0; // m short of the stop point a player's train still belongs to the stop
const STUCK_LIMIT: f64 = 20.0 * 60.0; // s without moving while it should: removed (see waits_for_timetable)
const AUTO_BLOCK_RELEASE: f64 = 1.0; // s: InterlockingManager.AUTO_BLOCK_RELEASE_TIME
const REPLAN_ETA: f64 = 0.1; // min: only this close to the end of the routes set (updateAlternativePlatform)
const WAIT_NEAR: f64 = 80.0; // m: waiting counts this close to the end of authority (RouteSection._updateWaitTimer)
const WAIT_SPEED: f64 = 3.333333333333333; // m/s: and this slow
const END_TO_BOGIE: f64 = 2.6; // m: the game's trains reach from their first to their last bogie (TrainComposition.initVirtualTrain; Berlin: 2.5-2.8)
const ROUTE_SET_MARGIN: f64 = 1.0; // s added to the routing time for the message to reach the clients
const TURN_DEACTIVATE: f64 = 10.0; // s after arriving before the driver leaves the cab
const TURN_ACTIVATE: f64 = 10.0; // s in the new cab before departing
const WALK_SPEED: f64 = 1.3888888888888888; // m/s the driver walks to the other cab
const INDEPENDENT: f64 = 2.0; // OperationMode of track without routes: trains set the switches there themselves (CCT_OperationMode.Independent)
const STOPS_SHORT: f64 = 0.5; // m before the place it aims at an AI train stands (TrainAIController._driveRaw)
const PLAYER_BACK: f64 = 3.0; // m: a player's train this far behind its front here has moved back
const PLAYER_BACK_MAX: f64 = 50.0; // m: the furthest it can (the client puts it back 5 m before a red signal it passed)
pub const IDLE_TAKEOVER: f64 = 180.0; // s (real time) a player's train may stand although it may go (idle_takeover)
pub const IDLE_GRACE: f64 = 90.0; // s (real time) the AI in its driver's game has to get on, then the server takes the train back (idle_take_back)
pub const STRAY_TIME: f64 = 60.0; // s (real time) after it to come back, then the server takes the train back (wrong_way_take_back)
const PAST_EXIT: &str = "stands past its exit signal"; // why a train gets no way out

fn round_half_even(x: f64) -> f64 {
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        x.round()
    }
}

/// Removal reasons (TRAIN_REMOVE)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveReason {
    Finished = 0,
    Stuck = 1,
}

/// Repaints from the server config: composition a timetable asks for -> (repaint
/// composition, weight), weights > 0.
pub type Repaints = HashMap<String, Vec<(String, f64)>>;

pub struct Traffic {
    pub map: Arc<MapData>,
    /// set before the first day loads (World::set_repaints)
    pub repaints: Repaints,
    pub data: Arc<GameData>,
    pub clock: WorldClock,
    pub density: i64,
    pub router: Router,
    rng: StdRng,
    next_id: u16,
    /// trains on the track, by id
    /// for car types and numbers only: they must not change the traffic
    car_rng: StdRng,
    pub trains: BTreeMap<u16, Train>,
    /// trains waiting to spawn, by spawn time
    pub pending: Vec<Train>,
    loaded_days: Vec<i64>,
    /// trips in the longest day plan loaded
    list_length: i64,
    /// false: only the trains given run (run_only)
    day_plans: bool,
    pub stats: Stats,
    pub problems: Vec<String>,
    /// messages for the clients: (type, data), all reliable
    pub events: Vec<(u8, Data)>,
    /// messages for one player: (player, type, data), all reliable
    pub notices: Vec<(u16, u8, Data)>,
    pub log: Vec<String>,
    /// players who hold up others: (player, train, what)
    pub offences: Vec<(u16, u16, Offence)>,
    /// s (real time) until the AI drives for a player who could go on but stands, 0: never
    pub idle_takeover: f64,
    /// s (real time) the AI then has to get on until the server takes the train back, 0: never
    pub idle_take_back: f64,
    /// s (real time) a player has to come back from where the train has no way until the server
    /// takes it back, 0: never
    pub wrong_way_take_back: f64,
    /// players' trains can't be driven into others, or back without end
    pub keep_apart: bool,
    block_signals: HashMap<SegId, Vec<f64>>,
    /// main signals with routes, by directed segment: (distance, signal index)
    route_signals: HashMap<SegId, Vec<(f64, usize)>>,
    /// places of the login triggers, by segment (LoginTrigger)
    logins: HashMap<SegId, Vec<f64>>,
    /// places of the signals where a route can end (canTerminateRoute), by segment
    end_signals: HashMap<SegId, Vec<f64>>,
    /// `stop_directions` of the trips, by id
    directions: RefCell<HashMap<i64, Option<Arc<Vec<usize>>>>>,
    pub signal_speeds: SignalSpeeds,
    clearance: Clearance,
    crossings: Crossings,
    /// what removed trains still lock: the game frees a destroyed route only after its
    /// release time (RouteSection.destroy -> releaseLockedRoute)
    gone: Vec<Held>,
    /// all locks of the trains' routes: (from, to, train, protection), by segment
    locks: HashMap<SegId, Vec<(f64, f64, u16, bool)>>,
    /// signals and markers by name
    signal_names: HashMap<String, usize>,
    switches: Switches,
    /// track that ends without routes: trains set the switch behind it themselves
    independent: HashSet<SegId>,
    self_block: SelfBlock,
    pub route_set_time: f64,
    /// minutes the game keeps a route locked behind a train, per signal
    release_times: Vec<f64>,
    physical: Option<Occupancy>,
    /// the trains under way when the world started have appeared
    started: bool,
    sign_limits: HashMap<SegId, Vec<SignLimit>>,
    pub off_map_stations: Vec<String>,
    /// (station, platform) where some timetable lets passengers on
    pub passenger_platforms: HashSet<(String, String)>,
}

impl Traffic {
    /// `data` must have had mark_off_map called with this map.
    pub fn new(map: Arc<MapData>, data: Arc<GameData>, clock: WorldClock, density: i64, seed: u64, off_map: Vec<String>) -> Self {
        let mut block_signals: HashMap<SegId, Vec<f64>> = HashMap::new();
        let mut route_signals: HashMap<SegId, Vec<(f64, usize)>> = HashMap::new();
        let mut end_signals: HashMap<SegId, Vec<f64>> = HashMap::new();
        let mut sign_limits: HashMap<SegId, Vec<SignLimit>> = HashMap::new();
        for (seg, sigs) in &map.signals_by_segment {
            let mut mains: Vec<f64> = sigs.iter().map(|&i| &map.signals[i]).filter(|s| !s.routes.is_empty()).map(|s| s.distance).collect();
            mains.sort_by(f64::total_cmp);
            if !mains.is_empty() {
                block_signals.insert(*seg, mains);
            }
            let mut withroutes: Vec<(f64, usize)> =
                sigs.iter().filter(|&&i| !map.signals[i].routes.is_empty()).map(|&i| (map.signals[i].distance, i)).collect();
            withroutes.sort_by(|a, b| a.0.total_cmp(&b.0));
            if !withroutes.is_empty() {
                route_signals.insert(*seg, withroutes);
            }
            let mut ends: Vec<f64> = sigs.iter().map(|&i| &map.signals[i]).filter(|s| s.terminates_route || !s.routes.is_empty()).map(|s| s.distance).collect();
            ends.sort_by(f64::total_cmp);
            if !ends.is_empty() {
                end_signals.insert(*seg, ends);
            }
            let mut signs: Vec<SignLimit> = sigs
                .iter()
                .map(|&i| &map.signals[i])
                .filter(|s| s.is_speed_sign() || s.is_signal_board())
                .map(|s| SignLimit {
                    distance: s.distance,
                    limit: s.speed_limit.unwrap_or(0.0),
                    kind: match s.limit_type {
                        _ if s.is_signal_board() => LimitKind::Signal,
                        Some(3) => LimitKind::TempSign,
                        _ => LimitKind::Sign,
                    },
                    immediate: s.immediate_limit,
                    supersedes: s.supersedes_limits,
                })
                .collect();
            // at one place the end of a limit (999, at once) comes before the new one, which so
            // stays. The game sorts by distance only; it does so in the one place there is (after
            // Berlin's Schlesisches Tor)
            signs.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(b.limit.total_cmp(&a.limit)));
            if !signs.is_empty() {
                sign_limits.insert(*seg, signs);
            }
        }
        let mut logins: HashMap<SegId, Vec<f64>> = HashMap::new();
        for s in map.signals.iter().filter(|s| s.is_login()) {
            if let Some(seg) = s.segment {
                logins.entry(seg).or_default().push(s.distance);
            }
        }
        let system = &data.interlocking_system;
        // ControlCenter.getRoutingTime: the interlocking profile's routeSettingTime, else 5 s;
        // the slowest profile, as the server does not know each signal's interlocking type
        let profiles: Vec<&Value> = match obj_get(system, "profiles") {
            Some(Value::Array(a)) => a.iter().collect(),
            Some(Value::Object(o)) => o.values().collect(),
            _ => vec![],
        };
        let times: Vec<f64> = profiles.iter().filter_map(|p| as_f64(obj_get(p, "routeSettingTime"))).collect();
        let route_set_time = times.iter().cloned().fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t)))).unwrap_or(5.0)
            + ROUTE_SET_MARGIN;
        // ControlCenter.getReleaseTime: of the interlocking the signal belongs to, else 5 s
        let mut release_by_name: HashMap<&str, f64> = HashMap::new();
        for (interlocking, route) in &data.interlocking_routes {
            let profile = data.interlocking_types.get(interlocking).and_then(|k| profiles.get(k.wrapping_sub(1)));
            if let (Some(signal), Some(time)) = (as_str(obj_get(route, "signal")), profile.and_then(|p| as_f64(obj_get(p, "releaseTime")))) {
                release_by_name.insert(signal, time);
            }
        }
        let release = |s: &Signal| match s.name.as_deref().and_then(|n| release_by_name.get(n)) {
            _ if s.auto_block => AUTO_BLOCK_RELEASE,
            Some(&time) => time,
            None => 5.0,
        };
        let release_times = map.signals.iter().map(|s| release(s) / 60.0).collect();
        let switches = Switches::new(map.clone());
        let independent = map.segments.values().filter(|s| s.operation_mode(s.length - 0.01) == Some(INDEPENDENT)).map(|s| s.id).collect();
        let signal_speeds = SignalSpeeds::new(map.clone(), Some(&data));
        let clearance = Clearance::new(&map, &data);
        let crossings = Crossings::new(map.clone());
        let signal_names = map.signals.iter().enumerate().filter_map(|(i, s)| Some((s.name.clone()?, i))).collect();
        let self_block = SelfBlock::new(map.clone(), system);
        let mut log = Vec::new();
        if signal_speeds.unprobed > 0 {
            log.push(format!(
                "Note: {} of {} route signals have no route speeds in the map export (exported before they existed): they get \
                 the route's signal speed only. Export the map again in the game (Ctrl+Shift+E) for the signals' own speeds.",
                signal_speeds.unprobed, signal_speeds.route_signals
            ));
        }
        let (crossing_count, switch_tracks) = crossings.counts();
        log.push(format!("Route locks: {crossing_count} track crossings, {switch_tracks} tracks of crossing switches"));
        let mut passenger_platforms = HashSet::new();
        // empty runs to and from sidings do not say that their doors stay shut
        for t in data.timetables.values().filter(|t| !t.is_service_run) {
            for s in t.stops.iter().filter(|s| s.open_doors && !s.is_virtual()) {
                for p in s.platform.iter().chain(&s.alt_platforms) {
                    passenger_platforms.insert((s.station.clone(), p.clone()));
                }
            }
        }
        Self {
            router: Router::new(map.clone()),
            map,
            data,
            clock,
            density,
            rng: StdRng::seed_from_u64(seed),
            car_rng: StdRng::seed_from_u64(seed ^ 0x0CA2_5000),
            next_id: 1,
            trains: BTreeMap::new(),
            pending: Vec::new(),
            loaded_days: Vec::new(),
            list_length: 0,
            day_plans: true,
            repaints: HashMap::new(),
            stats: Stats::default(),
            problems: Vec::new(),
            events: Vec::new(),
            notices: Vec::new(),
            offences: Vec::new(),
            idle_takeover: IDLE_TAKEOVER,
            idle_take_back: IDLE_GRACE,
            wrong_way_take_back: STRAY_TIME,
            keep_apart: true,
            log,
            block_signals,
            route_signals,
            end_signals,
            directions: RefCell::default(),
            logins,
            signal_speeds,
            clearance,
            crossings,
            gone: Vec::new(),
            locks: HashMap::new(),
            signal_names,
            switches,
            independent,
            self_block,
            route_set_time,
            release_times,
            physical: None,
            started: false,
            sign_limits,
            off_map_stations: off_map,
            passenger_platforms,
        }
    }

    // -- update --------------------------------------------------------------------------

    /// Advance the traffic by dt simulated seconds (the clock was advanced already).
    pub fn update(&mut self, dt: f64) {
        if dt <= 0.0 {
            return;
        }
        self.ensure_days();
        let now = self.clock.minutes;
        self.spawn_due(now);
        let mut occupancy = self.occupancy(None);
        self.gone.retain(|h| h.left_at.is_none_or(|t| now < t + h.release));
        self.locks = self.all_locks();
        self.physical = None;
        let ids: Vec<u16> = self.trains.keys().copied().collect();
        for id in ids {
            let Some(mut train) = self.trains.remove(&id) else { continue };
            // the train is out of the map while it is updated: physical occupancy must
            // still see it for the others
            self.update_train(&mut train, dt, now, &mut occupancy);
            if train.state != State::Done {
                self.notify_platforms(&mut train);
                self.trains.insert(id, train);
            }
        }
    }

    fn update_train(&mut self, train: &mut Train, dt: f64, now: f64, occupancy: &mut Occupancy) {
        self.settle_aspects(train, now);
        if train.driver.is_some() {
            self.update_player_train(train, dt, now, occupancy);
            return;
        }
        if self.move_up(train, now, occupancy) {
            return;
        }
        if now >= train.cab_change_at || train.state != State::Dwell {
            train.cab_rear_leads = train.rear_leads;
        }
        if train.state == State::Dwell {
            if !train.turn_pending && now >= train.turning_until && self.next_trip_starts_at_once(train) {
                // after changing ends if it leaves the other way
                self.depart(train);
                if train.doors == Doors::Closed && train.boards_at_stop() {
                    self.open_doors(train, false); // after a service run
                } else {
                    self.notify_stop(train);
                }
            }
            if train.turn_pending {
                self.turn_at_stop(train, now);
            }
            if !train.turn_pending && (train.has_way_on() || train.preclear_at.is_some_and(|p| now >= p)) {
                self.preclear(train, occupancy);
            }
            if self.next_trip_starts_at_once(train) {
                return; // only once it has changed ends, however late the train is
            }
            if train.doors != Doors::Closing {
                if !self.time_to_leave(train, now) {
                    return;
                }
                if self.no_way_on(train, now) {
                    let since = *train.signal_wait.get_or_insert(now);
                    if (now - since) * 60.0 > STUCK_LIMIT {
                        self.remove(train, RemoveReason::Stuck);
                    }
                    return;
                }
                if !self.signal_lets_leave(train, now) {
                    self.wait_for_signal(train, now, occupancy);
                    return;
                }
                train.signal_wait = None;
                train.blocked_since = None;
            }
            if train.doors == Doors::Open {
                self.close_doors(train, now);
                return;
            }
            if train.doors == Doors::Closing {
                if now < train.closing_until {
                    return;
                }
                train.doors = Doors::Closed;
            }
            train.delay = now - train.depart_at;
            self.depart(train);
            if train.state == State::Dwell {
                // the next trip starts here
                if train.boards_at_stop() {
                    self.open_doors(train, false);
                } else {
                    self.notify_stop(train);
                }
            }
            if train.state != State::Running {
                return;
            }
        }
        if train.state != State::Running {
            return;
        }

        // movement authority
        self.plan_ahead(train);
        if self.extend_authority(train, occupancy) {
            train.blocked_since = None;
        } else if train.eoa - train.odo < WAIT_NEAR && train.speed < WAIT_SPEED {
            self.maybe_replan(train, now, occupancy);
        } else {
            train.blocked_since = None;
        }

        self.follow_self_block(train, occupancy);
        let (allowed, zero_dist) = self.allowed_speed(train, dt);
        let v = train.speed;
        let mut v_new = if allowed >= v { allowed.min(v + ACCEL * dt) } else { allowed.max(v - BRAKE_MAX * dt) };
        let mut ds = ((v + v_new) / 2.0 * dt).max(0.0);
        if ds >= zero_dist {
            ds = zero_dist;
            v_new = 0.0;
        }
        if ds > 0.0 {
            self.pass_signs(train, 0.0, ds);
            self.advance(train, ds);
        }
        train.speed = v_new;
        self.set_switch(train, now);

        self.release_behind(train);

        if train.target.is_some_and(|t| t <= 0.05) && train.speed < 0.05 {
            train.target = Some(0.0);
            self.arrive(train, now);
            return;
        }
        if train.speed < 0.05 {
            match train.stopped_since {
                None => train.stopped_since = Some(now),
                Some(_) if self.waits_for_timetable(train, now) => train.stopped_since = Some(now),
                Some(since) if (now - since) * 60.0 > STUCK_LIMIT => self.remove(train, RemoveReason::Stuck),
                _ => {}
            }
        } else {
            train.stopped_since = None;
        }
    }

    // -- reports -------------------------------------------------------------------------

    /// The rear of the train, looking away from it: its front once it has changed ends.
    fn rear_end(&self, train: &Train) -> Option<Pos> {
        let &(seg, lo, _) = self.router.tail_of(train.front, &train.trail, train.length).last()?;
        Some((self.router.reverse(seg)?, self.router.length(seg) - lo))
    }

    /// (id, segment, distance, speed, rear_leads) for all trains on the track, as seen from the
    /// end the driver is at.
    pub fn snapshot(&self) -> Vec<(u16, SegId, f64, f64, bool)> {
        let seen = |t: &Train| {
            let (segment, distance) = if t.cab_rear_leads == t.rear_leads { t.front } else { self.rear_end(t).unwrap_or(t.front) };
            (t.id, segment, distance, t.speed, t.cab_rear_leads)
        };
        self.trains.values().map(seen).collect()
    }

    /// Pairs of trains whose occupied track overlaps (should never happen).
    pub fn check_overlaps(&self) -> Vec<(u16, u16)> {
        let mut occ: Occupancy = HashMap::new();
        let mut hits = Vec::new();
        for train in self.trains.values() {
            for (s, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length) {
                let (seg, lo, hi) = self.router.canonical_piece(s, lo, hi);
                if let Some(list) = occ.get(&seg) {
                    for &(olo, ohi, tid) in list {
                        if lo < ohi - 0.5 && olo < hi - 0.5 {
                            let pair = (tid.min(train.id), tid.max(train.id));
                            if !hits.contains(&pair) {
                                hits.push(pair);
                            }
                        }
                    }
                }
                occ.entry(seg).or_default().push((lo, hi, train.id));
            }
        }
        hits
    }
}
