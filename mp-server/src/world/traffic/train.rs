//! A train, its way (legs), its routes and what they keep locked.

use std::collections::VecDeque;
use std::sync::Arc;

use rand::rngs::StdRng;

use super::cars::CarDraw;
use super::driving::Driving;
use super::forecast::Late;
use super::formation::{Change, Planned};
use super::standing::Standing;
use super::motion::LimitChange;
use super::PLAYER_BACK;
use crate::gamedata::{Stop, Timetable};
use crate::mapdata::{round_half_even, SegId};
use crate::world::crossings::Lock;
use crate::world::routing::{Piece, Pos};
use crate::world::signalspeed::Choice;

const EXIT_BEFORE: f64 = 1.5; // min before a trip's first departure that a train may leave the siding it waits in

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    Dwell,
    Running,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doors {
    Closed,
    Open,
    Closing,
}

/// A stop of a train's chain: trip position in the chain, index into its stops on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopKey {
    pub trip: usize,
    pub real: usize,
}

/// Path from the train's front to the next stop point.
#[derive(Debug, Clone)]
pub struct Leg {
    pub segments: Arc<Vec<SegId>>,
    pub length: f64,
    pub stop: StopKey,
    pub reverse_first: bool,
    pub platform: String,
    pub direction: usize,
    /// stops it passes on the way, with their distance along the path
    pub vias: Vec<(StopKey, f64)>,
    /// leads past a signal where routes only end: no way for the game
    pub(super) stranded: bool,
}

impl Leg {
    /// The next trip starts at the stop where the train stands anyway.
    pub(super) fn stays(&self) -> bool {
        self.length <= 0.0
    }
}

/// A stop on the path planned for a train.
pub(super) struct StopPoint<'a> {
    pub(super) key: StopKey,
    /// route distance of the stop point
    pub(super) s: f64,
    pub(super) platform: &'a str,
}

/// A main signal's route set for a train.
#[derive(Debug, Clone)]
pub struct RouteEntry {
    pub signal: String,
    pub route: usize,
    pub target: String,
    pub odo: f64,
    pub segment: SegId,
    pub clear_at: f64,
    /// km/h: timetable speed limit of the stop the route leads to
    pub tt: Option<f64>,
    /// the stop asks for on sight, and the signal has an aspect for it
    pub on_sight: bool,
    /// km/h the signal shows, None: no limit
    pub speed: Option<f64>,
    /// km/h at which the game's AI passes the aspect shown (speedLimitAI), whatever the signal's speed
    pub ai_speed: Option<f64>,
    /// self-block signal: (speed with free blocks, speed with one free block)
    pub self_block: Option<(Option<f64>, Option<f64>)>,
    /// set with a train on its track (allowOnSight): the clients' game may set it too
    pub allow_occupied: bool,
    /// the aspect every game should show for it (for the clients' log), as far as the export tells
    pub shown: Option<String>,
    /// the interlocking route its aspect comes from
    pub aspect: Option<Choice>,
    /// names of the signals of the train's routes before this one, the newest last
    pub(super) came_from: Vec<String>,
    /// minutes when the aspect is chosen for good, just before the signal shows; None: it is
    pub(super) choose_at: Option<f64>,
}

impl RouteEntry {
    /// km/h that MainSignal.getSpeedLimit gives in every game, 999 without a limit; 0: not known.
    pub(super) fn shown_speed(&self) -> i64 {
        match self.shown {
            Some(_) => self.speed.map_or(999, |v| round_half_even(v) as i64),
            None => 0,
        }
    }
}

/// A part of a train's route that the game keeps locked until the whole train has left it
/// (RouteSection subsections), and a moment longer.
#[derive(Debug, Clone)]
pub(super) struct Held {
    /// its track
    pub(super) pieces: Vec<Piece>,
    /// what else it locks (crossings.rs)
    pub(super) locks: Vec<Lock>,
    /// odo of the route's signal
    pub(super) signal_odo: f64,
    pub(super) end_odo: f64,
    /// minutes it stays locked behind the train
    pub(super) release: f64,
    /// minutes when the tail left it
    pub(super) left_at: Option<f64>,
    /// the train has changed ends in it: left when no part of the train is on it any more
    pub(super) turned: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Report {
    pub segment: SegId,
    pub distance: f64,
    pub speed: f64,
    pub doors: bool,
}

/// What the server keeps of the player who drives a train. It starts anew with every take-over.
/// Handed back, `furthest` and `passed_end` still count where the AI's train has to move up.
#[derive(Debug, Clone)]
pub(super) struct Player {
    pub(super) report: Option<Report>,
    pub(super) report_new: bool,
    /// s it has been standing
    pub(super) still: f64,
    pub(super) doors: bool,
    /// s (real time) it has been standing with a player although it may go
    pub(super) idle: f64,
    /// odo from which it has to get on (IDLE_PROGRESS), and the odo at the last look
    pub(super) idle_odo: f64,
    pub(super) idle_seen: f64,
    /// s (real time) since its driver's game was told to let the AI drive
    pub(super) relieved: Option<f64>,
    /// s (real time) it has been standing where its player is to couple or split it
    pub(super) coupling: f64,
    /// s (real time) a player has been changing ends, until the driver is in the other cab
    pub(super) turning: Option<f64>,
    /// m a player has driven where the train has no way, and s (real time) since the warning
    pub(super) stray: f64,
    pub(super) stray_for: Option<f64>,
    /// the furthest it got with this driver in this direction (odo): moving back counts from there
    pub(super) furthest: f64,
    /// how far a player's train may move: the odo of the next train ahead, and m backwards
    pub(super) room_odo: f64,
    pub(super) room_back: f64,
    /// the signal at the end of its authority, once a player has passed it (odo)
    pub(super) passed_end: Option<f64>,
    /// s (real time) its driver has lost by driving slowly, whether they were warned, and the odo
    /// up to which the way counts
    pub(super) lost: f64,
    pub(super) lost_warned: bool,
    pub(super) lost_odo: f64,
    /// speeding, red signals, the wrong cab
    pub(super) driving: Driving,
}

impl Player {
    /// A player takes over a train at `odo`. `other_cab`: the driver has to change ends first.
    pub(super) fn new(odo: f64, doors: bool, other_cab: bool) -> Self {
        Self {
            report: None,
            report_new: false,
            still: 0.0,
            doors,
            idle: 0.0,
            idle_odo: odo,
            idle_seen: odo,
            relieved: None,
            coupling: 0.0,
            turning: other_cab.then_some(0.0),
            stray: 0.0,
            stray_for: None,
            furthest: odo,
            room_odo: f64::INFINITY,
            room_back: PLAYER_BACK,
            passed_end: None,
            lost: 0.0,
            lost_warned: false,
            lost_odo: odo,
            driving: Driving::default(),
        }
    }

    /// The train goes the other way from here. With a player, that one has to walk to the other cab.
    pub(super) fn train_turned(&mut self, odo: f64, driven: bool) {
        self.furthest = odo;
        self.lost_odo = odo;
        self.room_odo = f64::INFINITY;
        self.room_back = PLAYER_BACK;
        self.turning = driven.then_some(0.0);
    }

    /// Its driver has as long as at first to get on.
    pub(super) fn start_idle(&mut self, odo: f64) {
        self.idle = 0.0;
        self.idle_odo = odo;
        self.idle_seen = odo;
        self.relieved = None;
    }
}

pub struct Train {
    pub id: u16,
    pub chain: Vec<Arc<Timetable>>,
    /// day index of each trip of the chain: a train runs on over midnight
    pub days: Vec<i64>,
    /// what the clients spawn: the timetable's composition, or a repaint of it
    pub composition: String,
    /// the composition the timetable asked for (= composition without a repaint)
    pub base_composition: String,
    /// car types and numbers, drawn when it appears
    pub cars: Vec<CarDraw>,
    /// the clients list its units from the end that is the tail now: it has changed ends since
    /// it appeared (formation.rs)
    pub(super) list_turned: bool,
    /// course number (Umlauf), 0 unknown
    pub course: u16,
    pub length: f64,
    /// the length the clients know: they hear of another one once the driver is in the other cab
    pub(super) told_length: f64,
    /// the stop where its length was changed, or can't be
    pub(super) formed_at: Option<StopKey>,
    /// `rear_leads` when it arrived at its stop
    pub(super) arrived_leads: bool,
    /// what its player is to do at a stop ahead: couple a unit or leave one
    pub(super) planned: Option<Planned>,
    /// the unit it has coupled or left, until the clients are told
    pub(super) changed_with: Option<(Change, u16)>,
    /// it is a unit that stands in a siding
    pub(super) standing: Option<Standing>,
    pub vmax: f64,
    pub(super) rng: StdRng,
    pub trip_index: usize,
    pub stop_index: usize,
    pub state: State,
    pub front: Pos,
    pub trail: Vec<SegId>,
    /// the end the game counts the cars from last is in front: a train that appeared in
    /// platform direction 2, until it changes ends (ControlCenter._spawn_spawnTrainCompositionInternal)
    pub rear_leads: bool,
    /// The same for the end the driver is at, which the clients see: a train that turns is routed
    /// the other way as soon as it stands (RouteSection.canSetNextSection only looks at the track),
    /// the driver changes ends later
    pub cab_rear_leads: bool,
    /// when an AI driver leaves the cab for the other one (world minutes)
    pub cab_change_at: f64,
    pub route: Vec<SegId>,
    pub target: Option<f64>,
    /// stops it passes on the way to the target, with the odo there
    pub(super) vias: Vec<(StopKey, f64)>,
    pub speed: f64,
    pub odo: f64,
    pub eoa: f64,
    pub eoa_is_signal: bool,
    /// (physical seg, lo, hi, odo where the front leaves it)
    pub reserved: Vec<(SegId, f64, f64, f64)>,
    /// what its routes lock besides their track (crossings.rs): (lock, odo where the tail frees it)
    pub(super) locks: Vec<(Lock, f64)>,
    /// m/s, of the speed limit signs
    pub sign_limit: Option<f64>,
    /// m/s, of the temporary ones, which the game keeps apart
    pub temp_limit: Option<f64>,
    /// m/s, of the main signals and signal boards
    pub signal_limit: Option<f64>,
    /// of the signs and signals the front has passed, for its first and last bogie
    pub(super) pending_limits: Vec<LimitChange>,
    /// odo of a sign that ended every other limit: the track's limit before it doesn't count any more
    pub(super) limits_from: Option<f64>,
    pub depart_at: f64,
    /// it left the last stop of its trip for a first stop elsewhere (out of a siding)
    pub(super) exit: Option<Exit>,
    pub ready_at: f64,
    pub stopped_since: Option<f64>,
    pub delay: f64,
    pub leg: Option<Leg>,
    pub blocked_by: Option<u16>,
    pub load: f64,
    pub doors: Doors,
    pub(super) closing_until: f64,
    /// s its doors take to close, with the warning
    pub(super) door_time: f64,
    /// minutes until the driver has changed ends
    pub(super) turning_until: f64,
    /// minute since which it waits at the end of its routes
    pub(super) blocked_since: Option<f64>,
    /// stops at another platform than their timetable has, as the clients know them
    pub(super) platforms: Vec<(StopKey, String)>,
    /// minutes of its next look for another platform, and for a detour
    pub(super) replan_at: f64,
    pub(super) detour_at: f64,
    /// a stop it has passed without stopping, with the odo there, up to the next route signal
    pub(super) passed_stop: Option<(StopKey, f64)>,
    /// the stop with a waiting time (routeSettingWaitTimer) it stands at or near, and since which minute
    pub(super) route_wait: Option<(StopKey, f64)>,
    /// the routes being set are on sight: a train is on their track (allowOnSight)
    pub(super) on_sight_now: bool,
    /// minute since which only the signal keeps it at its stop
    pub(super) signal_wait: Option<f64>,
    /// minute since which it stands with no other train in its way (`is_stuck`)
    pub(super) first_since: Option<f64>,
    /// minute until which it is known to have no way on (`no_way_on`)
    pub(super) no_way_until: f64,
    pub signal_routes: Vec<RouteEntry>,
    pub(super) held: Vec<Held>,
    /// names of the signals of its last routes, the newest last (interlocking routes' `from`)
    pub(super) recent_signals: Vec<String>,
    pub driver: Option<u16>,
    pub(super) player: Player,
    pub parked: bool,
    /// could not appear because the same trip is on the way already
    pub(super) twin: bool,
    pub next_leg: Option<Leg>,
    /// the legs behind the next stop, planned already: the game sets routes over stops too
    pub(super) ahead: VecDeque<Leg>,
    /// nothing more to plan behind `ahead`: the train turns there, or its last trip ends
    pub(super) ahead_end: bool,
    /// places of the trips of its chain in their day's list
    pub(super) places: Vec<i64>,
    /// odo from which plan_ahead has to look again: its rear leaves a route section there
    pub(super) ahead_from: f64,
    /// minute at which it sets the switch it stands before, on track without routes
    pub(super) switch_at: Option<f64>,
    /// minute until which it stands on after setting one
    pub(super) switch_until: f64,
    /// odo of the stop point it stands at
    pub(super) stop_odo: f64,
    /// it stopped short and changed ends there: m its stop point lies behind it, and the odo of the
    /// signal it leaves by, if it stands past that one
    pub(super) short: f64,
    pub(super) exit_behind: Option<f64>,
    /// minute from which the departure route may be set (-inf: at once)
    pub(super) preclear_at: Option<f64>,
    pub turn_pending: bool,
    /// s before the departure the route out of the stop may be set, by signal
    pub(super) departure_offsets: Vec<(usize, f64)>,
    /// why the next route is not set (the game's reason)
    pub waiting_for: Option<&'static str>,
    /// the stop it last left, and at which minute
    pub(super) left: Option<(StopKey, f64)>,
    /// the delays the clients have been told of (forecast.rs)
    pub(super) told_late: Vec<Late>,
}

impl Train {
    /// Have the clients been told that it runs late?
    pub fn is_late(&self) -> bool {
        !self.told_late.is_empty()
    }

    /// A unit that stands in a siding, without a trip of its own?
    pub fn is_unit(&self) -> bool {
        self.standing.is_some()
    }

    /// At a stop with open doors.
    pub fn stands_open(&self) -> bool {
        self.state == State::Dwell && self.doors == Doors::Open
    }

    pub fn trip(&self) -> Option<&Arc<Timetable>> {
        self.chain.get(self.trip_index)
    }

    /// The day index the times of a trip of the chain count from.
    pub fn day_of(&self, trip: usize) -> i64 {
        self.days.get(trip).or(self.days.last()).copied().unwrap_or(0)
    }

    /// `day_of` the current trip.
    pub fn day(&self) -> i64 {
        self.day_of(self.trip_index)
    }

    pub fn stop(&self) -> Option<&Stop> {
        let trip = self.trip()?;
        trip.real.get(self.stop_index).map(|&k| &trip.stops[k])
    }

    pub fn stop_key(&self) -> StopKey {
        StopKey { trip: self.trip_index, real: self.stop_index }
    }

    pub fn stop_at(&self, key: StopKey) -> &Stop {
        self.chain[key.trip].real_stop(key.real)
    }

    pub(super) fn n_real(&self) -> usize {
        self.trip().map(|t| t.real.len()).unwrap_or(0)
    }

    /// Do the doors open for passengers at the current stop? Never on a service run
    /// (TrainAIController.updateOpenDoors).
    pub(super) fn boards_at_stop(&self) -> bool {
        self.trip().is_some_and(|t| !t.is_service_run) && self.stop().is_some_and(|s| s.open_doors && s.stop_at_station && !s.is_virtual())
    }

    /// The stops on the path planned so far, the one it stands at (0) or runs to first.
    pub(super) fn stop_points(&self) -> Vec<StopPoint<'_>> {
        let mut out = Vec::with_capacity(2 + self.ahead.len());
        let mut s = self.target.unwrap_or(0.0);
        let platform = self.leg.as_ref().map_or("", |l| l.platform.as_str());
        if self.state == State::Dwell {
            out.push(StopPoint { key: self.stop_key(), s: 0.0, platform });
            if let Some(next) = &self.next_leg {
                out.push(StopPoint { key: next.stop, s, platform: &next.platform });
            }
        } else if let Some(leg) = &self.leg {
            out.push(StopPoint { key: leg.stop, s, platform });
        }
        for leg in &self.ahead {
            s += leg.length;
            out.push(StopPoint { key: leg.stop, s, platform: &leg.platform });
        }
        out
    }

    /// Route distance of the first stop point behind route distance s.
    pub(super) fn stop_after(&self, s: f64) -> Option<f64> {
        self.stop_points().iter().map(|p| p.s).find(|&p| p > s)
    }

    /// Has it a way on from the stop it stands at, planned already?
    pub(super) fn has_way_on(&self) -> bool {
        self.next_leg.is_some() || !self.ahead.is_empty()
    }

    /// Is the way on planned to a stop somewhere else? The next trip starting where the train
    /// stands is no way on: it may leave the other way.
    pub(super) fn drives_on(&self) -> bool {
        self.next_leg.is_some() || self.ahead.iter().any(|l| !l.stays())
    }

    /// The first leg planned behind the stop becomes the next one.
    pub(super) fn take_next(&mut self) {
        if self.next_leg.is_none() && self.ahead.front().is_some_and(|l| !l.stays()) {
            let leg = self.ahead.pop_front().unwrap();
            self.target = Some(self.target.unwrap_or(0.0) + leg.length);
            self.next_leg = Some(leg);
        }
    }

    /// Do passengers ride on from the current stop? Never on a service run, nor behind the last
    /// passenger stop of a trip (TrainAIController: everybody gets off there).
    pub(super) fn carries_on(&self) -> bool {
        self.trip().is_some_and(|t| !t.is_service_run && self.stop_index + 1 < t.real.len() && !t.passengers_end_by(self.stop_index))
    }

    /// Drives the path from its front.
    pub(super) fn take_path(&mut self, leg: &Leg) {
        self.route = leg.segments.to_vec();
        self.target = Some(leg.length);
        self.vias = leg.vias.iter().map(|&(key, s)| (key, self.odo + s)).collect();
        self.ahead_from = f64::MIN;
        self.switch_at = None;
    }

    /// Absolute minutes of the departure from a stop of the chain.
    pub fn stop_departure(&self, key: StopKey) -> f64 {
        self.day_of(key.trip) as f64 * 1440.0 + self.chain[key.trip].real_time(key.real)
    }

    /// The departure time of the route section into a stop, for the signal behind it. Where the
    /// next trip starts elsewhere, 1.5 min before its first departure: the train stays in the
    /// siding until then (ControlCenterTrip._createRouteSectionsTo).
    pub(super) fn section_departure(&self, key: StopKey) -> f64 {
        self.exit_departure(key).unwrap_or_else(|| self.stop_departure(key))
    }

    /// `section_departure` of a trip's last stop if the next trip starts elsewhere.
    pub(super) fn exit_departure(&self, key: StopKey) -> Option<f64> {
        if key.real + 1 < self.chain[key.trip].real.len() {
            return None;
        }
        let next = self.chain.get(key.trip + 1).filter(|t| !t.real.is_empty())?;
        let last = self.stop_at(key);
        let platform = self.leg.as_ref().filter(|l| l.stop == key).map(|l| l.platform.as_str()).or(last.platform.as_deref())?;
        (!next.real_stop(0).is_where(last, platform)).then(|| self.stop_departure(StopKey { trip: key.trip + 1, real: 0 }) - EXIT_BEFORE)
    }

    /// The section it left its last stop in, while it is still there.
    pub(super) fn exit(&self) -> Option<Exit> {
        self.exit.filter(|e| self.state != State::Dwell && self.odo < e.signal_odo)
    }

    /// Absolute minutes of the arrival at a stop of the chain (Timetable.getArrivalTime).
    pub fn stop_arrival(&self, key: StopKey) -> f64 {
        self.day_of(key.trip) as f64 * 1440.0 + self.chain[key.trip].real_arrival(key.real)
    }

    pub fn describe(&self) -> String {
        let trip = self.trip().unwrap_or_else(|| self.chain.last().unwrap());
        let first = trip.real.first().map(|&i| trip.stops[i].station.as_str()).unwrap_or("?");
        let last = trip.real.last().map(|&i| trip.stops[i].station.as_str()).unwrap_or("?");
        let m = (trip.departure_time as i64).rem_euclid(1440);
        format!(
            "{} {:02}:{:02} {}->{}",
            if trip.line.is_empty() { "service" } else { &trip.line },
            m / 60,
            m % 60,
            first,
            last
        )
    }

    /// Background traffic: the game keeps the trip out of its menus, but the train runs and
    /// is seen as any other. Players can't take it over.
    pub fn is_hidden(&self) -> bool {
        self.trip().is_none_or(|t| t.hidden)
    }
}

/// The route section a train is still in after it left a trip's last stop: the game keeps its
/// departure time, so the signal behind it waits for that although the train is under way.
#[derive(Debug, Clone, Copy)]
pub(super) struct Exit {
    pub(super) stop: StopKey,
    pub(super) departure: f64,
    /// where the section ends: the next main signal
    pub(super) signal_odo: f64,
}
