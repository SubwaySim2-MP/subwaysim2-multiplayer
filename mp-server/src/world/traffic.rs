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

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use mp_proto::{msg, Data};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::Value;

use super::clearance::{self, Clearance, Rule};
use super::clock::WorldClock;
use super::crossings::{Crossings, Lock};
use super::routing::{Piece, Pos, Router, Switches};
use super::selfblock::{taken, Occupancy, SelfBlock};
use super::signalspeed::{Choice, SignalSpeeds, MATCH_LOOKAHEAD_SECTIONS};
use crate::gamedata::{Detour, Draw, GameData, Stop, Timetable};
use crate::json::{as_f64, as_str, obj_get};
use crate::mapdata::{MapData, Route, SegId, Signal};

pub const KMH: f64 = 1.0 / 3.6;
const ACCEL: f64 = 0.7; // m/s2, as the game's AI (TrainAIController.acceleration)
const BRAKE: f64 = 0.8; // m/s2, service braking used for planning
const BRAKE_MAX: f64 = 1.3; // m/s2, what the controller may use to recover
const MIN_DWELL: f64 = 8.0; // s at stops with doors, none without (TrainAIController.updateWaitForDeparture)
const LEAVE_EARLY: f64 = 1.5; // min before the departure that trains without boarding passengers may leave
const DEPARTURE_SIGNAL_RANGE: f64 = 250.0; // m ahead of the stop a signal must be clear to leave
const DEPARTURE_SIGNAL_RANGE_INDEPENDENT: f64 = 50.0; // m: the same on track without routes
pub const SIGNAL_MARGIN: f64 = 8.5; // stop this far before the end of authority at a signal (TrainAIController._driveRaw)
const CREEP: f64 = 1.0; // m/s: final approach speed to a stop point
const SPAWN_FROM: f64 = 1.5; // min before the departure a train may appear (ControlCenter.spawnBeforeDepartureMax)
const SPAWN_UNTIL: f64 = 0.5; // min before the departure it no longer may (spawnBeforeDepartureMin)
const SPAWN_AT_START: f64 = 8.0; // min before their departure trains appear when the world starts (spawnBeforeDepartureMaxInitial)
const LOGIN_RANGE: f64 = 1000.0; // m before a signal a login trigger counts for it (RouteSection.initialize)
const SPAWN_BEHIND: f64 = 200.0; // m behind a new train to the signal its route starts at (_spawn_lockPlatformRoute)
const SPAWN_AHEAD: f64 = 5000.0; // m ahead of it to the signal the route ends at (findTerminatingSignal)
const SPAWN_SIGNAL_OVERRUN: f64 = 4.0; // m a signal may stand behind the end of the train and still count
const SPAWN_SEGMENTS: usize = 50; // segments looked at for it
const PASS_REACHED: f64 = 15.0; // m before a stop point a passing train counts as there (TrainAIController._driveRaw)
pub const PLAYER_STOP_TOLERANCE: f64 = 30.0; // m short of the stop point a player's train still belongs to the stop
const PLAYER_AT_POINT: f64 = 3.0; // m: this close to its stop point it has arrived, whatever the platform's length
const AT_PLATFORM: f64 = 0.6; // share of a train at the platform for its player to have made the stop (TaskStopAtPlatform.isAtPlatform)
const AT_PLATFORM_TURNING: f64 = 0.98; // the same where it changes ends: all of it (1, of which Station.isAtPlatform takes 0.98)
const EXIT_CLEAR: f64 = 0.5; // m a train moved up stands before its exit signal at least
const MOVE_UP_SPEED: f64 = 2.0; // m/s the clients take at least to show a train move up to its stop point
const MOVE_UP_EXTRA: f64 = 8.0; // s more until it stands there for everybody
const PLAYER_STOP_STILL: f64 = 2.0; // s standing still before it counts
const PLAYER_JUMP: f64 = 80.0; // m: a report further ahead than this per report is a jump
const STUCK_LIMIT: f64 = 20.0 * 60.0; // s without moving while it should: removed (see waits_for_timetable)
/// `Train::waiting_for` where the timetable's direction leads nowhere
pub const NO_WAY: &str = "no way on in the timetable's direction";
const NO_WAY_RETRY: f64 = 5.0; // s: ControlCenterTrip._nextStopRetryCooldown
const REVERSE_PENALTY: f64 = 2000.0; // m: prefer paths without reversing mid-trip
const ON_SIGHT_GAP: f64 = 10.0; // m a train on sight stops behind the one on its track (own value: the game has none)
const SIGNAL_AT_STOP: f64 = 20.0; // m: a signal this close before a stop point belongs to the stop
const AUTO_BLOCK_RELEASE: f64 = 1.0; // s: InterlockingManager.AUTO_BLOCK_RELEASE_TIME
const FROM_LOOKBACK: usize = 4; // InterlockingManager.FROM_LOOKBACK_SECTIONS
const REPLAN_AFTER: f64 = 10.0; // s waiting at a signal before trying an alternative platform (ControlCenterTrip)
const DEFAULT_RELEASE: f64 = 5.0 / 60.0; // min: ControlCenter.getReleaseTime without an interlocking
const GONE: u16 = u16::MAX; // the owner of locks of removed trains
const REPLAN_RETRY: f64 = 1.0; // s between further tries (the game tries every frame)
const DETOUR_RETRY: f64 = 2.0; // s between looks for a detour (ControlCenterTrip.DETOUR_CHECK_INTERVAL)
const REPLAN_ETA: f64 = 0.1; // min: only this close to the end of the routes set (updateAlternativePlatform)
const WAIT_NEAR: f64 = 80.0; // m: waiting counts this close to the end of authority (RouteSection._updateWaitTimer)
const WAIT_SPEED: f64 = 3.333333333333333; // m/s: and this slow
const CHOOSE_BEFORE: f64 = 0.3; // s before a signal shows on the clients that its aspect is chosen (time for the message)
const END_TO_BOGIE: f64 = 2.6; // m: the game's trains reach from their first to their last bogie (TrainComposition.initVirtualTrain; Berlin: 2.5-2.8)
const ROUTE_SET_MARGIN: f64 = 1.0; // s added to the routing time for the message to reach the clients
const EXIT_BEFORE: f64 = 1.5; // min before a trip's first departure that a train may leave the siding it waits in
const TURN_DEACTIVATE: f64 = 10.0; // s after arriving before the driver leaves the cab
const TURN_ACTIVATE: f64 = 10.0; // s in the new cab before departing
const WALK_FAST: f64 = 3.0; // s the walk takes at most at stops with fastTurnAround
const WALK_SPEED: f64 = 1.3888888888888888; // m/s the driver walks to the other cab
const SECTIONS_AHEAD: usize = 10; // a trip plans the way to one more stop while it has at most as many route sections (ControlCenterTrip.executeCurrentCommand)
const INDEPENDENT: f64 = 2.0; // OperationMode of track without routes: trains set the switches there themselves (CCT_OperationMode.Independent)
const SWITCH_BEFORE: f64 = 5.0; // m before the end of the segment a train stops to set the switch behind it (TrainAIController._driveToLocation)
const SWITCH_BEFORE_TRAILING: f64 = 25.0; // m: the same where only the way back is set wrong
const SWITCH_SET: f64 = 3.0; // s it stands before it sets the switch
const SWITCH_WAIT: f64 = 5.0; // s it stands on after that
const STOPS_SHORT: f64 = 0.5; // m before the place it aims at an AI train stands (TrainAIController._driveRaw)
const PLAYER_LEFT: f64 = 15.0; // m behind the stop point a player's train has left the stop, whatever the timetable
const PLAYER_PASSED: f64 = 60.0; // m behind the stop point a player's train that moves on has passed the stop
const PLAYER_BACK: f64 = 3.0; // m: a player's train this far behind its front here has moved back
const PLAYER_BACK_SIGNAL: f64 = 0.2; // m: already this far, when that is back before a signal
const PLAYER_BACK_MAX: f64 = 50.0; // m: the furthest it can (the client puts it back 5 m before a red signal it passed)
const PLAYER_BACK_SPEED: f64 = 3.0; // m/s: and no faster
pub const IDLE_TAKEOVER: f64 = 180.0; // s (real time) a player's train may stand although it may go (idle_takeover)
const IDLE_WARNING: f64 = 60.0; // s before that its driver is warned
const IDLE_PROGRESS: f64 = 100.0; // m a train has to get on for its driver not to count as idle: creeping is no driving
const IDLE_SPEED: f64 = 1.0; // m/s: at this speed the time stands still until it has got that far
pub const IDLE_GRACE: f64 = 90.0; // s (real time) the AI in its driver's game has to get on, then the server takes the train back (idle_take_back)
const TURN_TIME: f64 = 120.0; // s (real time) a player has for changing ends besides the walk, before standing counts
const STRAY_DISTANCE: f64 = 50.0; // m a player may drive where the train has no way before a warning
pub const STRAY_TIME: f64 = 60.0; // s (real time) after it to come back, then the server takes the train back (wrong_way_take_back)
const BODY_GAP: f64 = 0.5; // m a player's train stays away from another one at least
const BODY_LOOK: f64 = 500.0; // m ahead of it to look for one
const BODY_INSIDE: f64 = 5.0; // m: deeper inside each other they are there already, it may drive out
const PAST_EXIT: &str = "stands past its exit signal"; // why a train gets no way out
const LIMIT_AHEAD: f64 = 8.0; // m: a lower limit is reached this far before it starts

/// Share of riders per time of day, as the game's Environment.passengerFrequency.
const PASSENGER_FREQUENCY: &[(f64, f64)] = &[
    (0.0, 0.2),
    (90.0, 0.1),
    (260.0, 0.15),
    (300.0, 0.5),
    (420.0, 0.85),
    (430.0, 1.0),
    (510.0, 1.0),
    (540.0, 0.85),
    (600.0, 0.5),
    (780.0, 0.5),
    (870.0, 0.65),
    (900.0, 0.85),
    (930.0, 1.0),
    (990.0, 1.0),
    (1050.0, 0.85),
    (1110.0, 0.7),
    (1200.0, 0.5),
    (1320.0, 0.2),
    (1440.0, 0.2),
];
const BOARD_MAX: f64 = 35.0; // percent boarding at a stop at the busiest time
const LEAVE_SHARE: (f64, f64) = (0.15, 0.4);

pub fn passenger_coeff(minute_of_day: f64) -> f64 {
    let m = minute_of_day.rem_euclid(1440.0);
    for w in PASSENGER_FREQUENCY.windows(2) {
        let ((m0, c0), (m1, c1)) = (w[0], w[1]);
        if m0 <= m && m <= m1 {
            return c0 + (c1 - c0) * (m - m0) / (m1 - m0).max(1.0);
        }
    }
    PASSENGER_FREQUENCY.last().unwrap().1
}

fn round_half_even(x: f64) -> f64 {
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        x.round()
    }
}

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
    stranded: bool,
}

impl Leg {
    /// The next trip starts at the stop where the train stands anyway.
    fn stays(&self) -> bool {
        self.length <= 0.0
    }
}

/// A stop on the path planned for a train.
struct StopPoint<'a> {
    key: StopKey,
    /// route distance of the stop point
    s: f64,
    platform: &'a str,
}

/// What a planning step aims for: a stop's station and platforms.
struct StopSpec {
    station: String,
    platform: Option<String>,
    alts: Vec<String>,
    any_platform: bool,
    /// track the way there runs over
    via: Vec<SegId>,
    /// only in this platform direction
    direction: Option<usize>,
    key: StopKey,
}

impl StopSpec {
    fn platforms(&self) -> Vec<String> {
        self.platform.iter().chain(self.alts.iter()).cloned().collect()
    }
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
    came_from: Vec<String>,
    /// minutes when the aspect is chosen for good, just before the signal shows; None: it is
    choose_at: Option<f64>,
}

impl RouteEntry {
    /// km/h that MainSignal.getSpeedLimit gives in every game, 999 without a limit; 0: not known.
    fn shown_speed(&self) -> i64 {
        match self.shown {
            Some(_) => self.speed.map_or(999, |v| round_half_even(v) as i64),
            None => 0,
        }
    }
}

/// A part of a train's route that the game keeps locked until the whole train has left it
/// (RouteSection subsections), and a moment longer.
#[derive(Debug, Clone)]
struct Held {
    /// its track
    pieces: Vec<Piece>,
    /// what else it locks (crossings.rs)
    locks: Vec<Lock>,
    /// odo of the route's signal
    signal_odo: f64,
    end_odo: f64,
    /// minutes it stays locked behind the train
    release: f64,
    /// minutes when the tail left it
    left_at: Option<f64>,
    /// the train has changed ends in it: left when no part of the train is on it any more
    turned: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Report {
    pub segment: SegId,
    pub distance: f64,
    pub speed: f64,
    pub doors: bool,
}

/// What a player does with a train that holds up others (`Traffic::offences`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offence {
    /// stood too long: the player's game was told to let its AI drive
    Idle,
    /// the train still doesn't get on: the server should take it back
    Stalled,
    /// drives where the train has no way: a warning
    Astray,
    /// still does: the server should take it back
    Lost,
}

/// One thing the game would draw by chance for a train; MP_Identity.lua hands it to the
/// game as "key=value".
#[derive(Debug, Clone, PartialEq)]
pub struct CarDraw {
    /// "pick", "unit" or "car:<pool>"
    pub key: String,
    pub value: String,
    /// numbers are unique within it; empty for a car type
    pool: String,
}

/// Draws as the game does: a pool vehicle by weight among the types that have free numbers,
/// a number among the free ones (any if there are none). `used`: (pool, number) taken.
fn draw_list(draws: &[Draw], rng: &mut StdRng, used: &mut HashSet<(String, String)>, out: &mut Vec<CarDraw>) {
    for draw in draws {
        match draw {
            Draw::Pick(options) => {
                let has_free = |draws: &[Draw]| match draws.first() {
                    Some(Draw::Unit { pool, min, max, step, .. }) => {
                        let pool = format!("unit:{pool}");
                        (*min..=*max).step_by(*step as usize).any(|n| !used.contains(&(pool.clone(), n.to_string())))
                    }
                    _ => true,
                };
                let mut free: Vec<_> = options.iter().filter(|o| o.1 > 0.0 && has_free(&o.2)).collect();
                if free.is_empty() {
                    free = options.iter().filter(|o| o.1 > 0.0).collect();
                }
                let mut left = rng.gen::<f64>() * free.iter().map(|o| o.1).sum::<f64>();
                let mut chosen = free.last().copied();
                for option in free {
                    if left < option.1 {
                        chosen = Some(option);
                        break;
                    }
                    left -= option.1;
                }
                let Some((name, _, draws)) = chosen else { continue };
                out.push(CarDraw { key: "pick".into(), value: name.clone(), pool: String::new() });
                draw_list(draws, rng, used, out);
            }
            Draw::Unit { pool, min, max, step, draws } => {
                let numbers: Vec<String> = (*min..=*max).step_by(*step as usize).map(|n| n.to_string()).collect();
                draw_number("unit".into(), format!("unit:{pool}"), &numbers, rng, used, out);
                draw_list(draws, rng, used, out);
            }
            Draw::Car { pool, numbers } => {
                let key = format!("car:{pool}");
                draw_number(key.clone(), key, numbers, rng, used, out);
            }
        }
    }
}

/// Are there free numbers for all these cars (ControlCenter.hasFreeVehicleNumbers)? A pool vehicle
/// needs one type that has some left besides the numbers the other cars take.
fn has_free_numbers(draws: &[Draw], used: &HashSet<(String, String)>) -> bool {
    type Range<'a> = (&'a str, i64, i64, i64);
    fn unit(draw: &Draw) -> Option<Range<'_>> {
        match draw {
            Draw::Unit { pool, min, max, step, .. } => Some((pool, *min, *max, *step)),
            _ => None,
        }
    }
    let free = |&(pool, min, max, step): &Range| {
        let pool = format!("unit:{pool}");
        (min..=max).step_by(step as usize).filter(|n| !used.contains(&(pool.clone(), n.to_string()))).count()
    };
    let mut needed: HashMap<Range, usize> = HashMap::new();
    for range in draws.iter().filter_map(unit) {
        *needed.entry(range).or_default() += 1;
    }
    if needed.iter().any(|(range, n)| free(range) < *n) {
        return false;
    }
    draws.iter().all(|draw| {
        let Draw::Pick(options) = draw else { return true };
        options.iter().filter(|o| o.1 > 0.0).any(|o| match o.2.first().and_then(unit) {
            None => true,
            Some(range) => {
                let n = needed.entry(range).or_default();
                let fits = free(&range) > *n;
                *n += fits as usize;
                fits
            }
        })
    })
}

fn draw_number(
    key: String,
    pool: String,
    numbers: &[String],
    rng: &mut StdRng,
    used: &mut HashSet<(String, String)>,
    out: &mut Vec<CarDraw>,
) {
    let mut free: Vec<&String> = numbers.iter().filter(|n| !used.contains(&(pool.clone(), n.to_string()))).collect();
    if free.is_empty() {
        free = numbers.iter().collect();
    }
    if free.is_empty() {
        return;
    }
    let value = free[rng.gen_range(0..free.len())].clone();
    used.insert((pool.clone(), value.clone()));
    out.push(CarDraw { key, value, pool });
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
    /// course number (Umlauf), 0 unknown
    pub course: u16,
    pub length: f64,
    pub vmax: f64,
    rng: StdRng,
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
    vias: Vec<(StopKey, f64)>,
    pub speed: f64,
    pub odo: f64,
    pub eoa: f64,
    pub eoa_is_signal: bool,
    /// (physical seg, lo, hi, odo where the front leaves it)
    pub reserved: Vec<(SegId, f64, f64, f64)>,
    /// what its routes lock besides their track (crossings.rs): (lock, odo where the tail frees it)
    locks: Vec<(Lock, f64)>,
    /// m/s, of the speed limit signs
    pub sign_limit: Option<f64>,
    /// m/s, of the temporary ones, which the game keeps apart
    pub temp_limit: Option<f64>,
    /// m/s, of the main signals and signal boards
    pub signal_limit: Option<f64>,
    /// of the signs and signals the front has passed, for its first and last bogie
    pending_limits: Vec<LimitChange>,
    /// odo of a sign that ended every other limit: the track's limit before it doesn't count any more
    limits_from: Option<f64>,
    pub depart_at: f64,
    /// it left the last stop of its trip for a first stop elsewhere (out of a siding)
    exit: Option<Exit>,
    pub ready_at: f64,
    pub stopped_since: Option<f64>,
    pub delay: f64,
    pub leg: Option<Leg>,
    pub blocked_by: Option<u16>,
    pub load: f64,
    pub doors: Doors,
    closing_until: f64,
    /// s its doors take to close, with the warning
    door_time: f64,
    /// minutes until the driver has changed ends
    turning_until: f64,
    /// minute since which it waits at the end of its routes
    blocked_since: Option<f64>,
    /// stops at another platform than their timetable has, as the clients know them
    platforms: Vec<(StopKey, String)>,
    /// minutes of its next look for another platform, and for a detour
    replan_at: f64,
    detour_at: f64,
    /// a stop it has passed without stopping, with the odo there, up to the next route signal
    passed_stop: Option<(StopKey, f64)>,
    /// the stop with a waiting time (routeSettingWaitTimer) it stands at or near, and since which minute
    route_wait: Option<(StopKey, f64)>,
    /// the routes being set are on sight: a train is on their track (allowOnSight)
    on_sight_now: bool,
    /// minute since which only the signal keeps it at its stop
    signal_wait: Option<f64>,
    /// minute until which it is known to have no way on (`no_way_on`)
    no_way_until: f64,
    pub signal_routes: Vec<RouteEntry>,
    held: Vec<Held>,
    /// names of the signals of its last routes, the newest last (interlocking routes' `from`)
    recent_signals: Vec<String>,
    pub driver: Option<u16>,
    report: Option<Report>,
    report_new: bool,
    player_still: f64,
    /// s (real time) it has been standing with a player although it may go
    idle: f64,
    /// odo from which it has to get on (IDLE_PROGRESS), and the odo at the last look
    idle_odo: f64,
    idle_seen: f64,
    /// s (real time) since its driver's game was told to let the AI drive
    relieved: Option<f64>,
    /// s (real time) a player has been changing ends, until the driver is in the other cab
    turning: Option<f64>,
    /// m a player has driven where the train has no way, and s (real time) since the warning
    stray: f64,
    stray_for: Option<f64>,
    /// the furthest it got with this driver in this direction (odo): moving back counts from there
    furthest: f64,
    /// how far a player's train may move: the odo of the next train ahead, and m backwards
    room_odo: f64,
    room_back: f64,
    player_doors: bool,
    /// the signal at the end of its authority, once a player has passed it (odo)
    passed_end: Option<f64>,
    pub parked: bool,
    /// could not appear because the same trip is on the way already
    twin: bool,
    pub next_leg: Option<Leg>,
    /// the legs behind the next stop, planned already: the game sets routes over stops too
    ahead: VecDeque<Leg>,
    /// nothing more to plan behind `ahead`: the train turns there, or its last trip ends
    ahead_end: bool,
    /// places of the trips of its chain in their day's list
    places: Vec<i64>,
    /// odo from which plan_ahead has to look again: its rear leaves a route section there
    ahead_from: f64,
    /// minute at which it sets the switch it stands before, on track without routes
    switch_at: Option<f64>,
    /// minute until which it stands on after setting one
    switch_until: f64,
    /// odo of the stop point it stands at
    stop_odo: f64,
    /// it stopped short and changed ends there: m its stop point lies behind it, and the odo of the
    /// signal it leaves by, if it stands past that one
    short: f64,
    exit_behind: Option<f64>,
    /// minute until which the clients show it move up to its stop point, and whether its doors
    /// open again then
    moving_up: Option<f64>,
    reopens: bool,
    /// minute from which the departure route may be set (-inf: at once)
    preclear_at: Option<f64>,
    pub turn_pending: bool,
    /// s before the departure the route out of the stop may be set, by signal
    departure_offsets: Vec<(usize, f64)>,
    /// why the next route is not set (the game's reason)
    pub waiting_for: Option<&'static str>,
}

impl Train {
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

    fn n_real(&self) -> usize {
        self.trip().map(|t| t.real.len()).unwrap_or(0)
    }

    /// Do the doors open for passengers at the current stop? Never on a service run
    /// (TrainAIController.updateOpenDoors).
    fn boards_at_stop(&self) -> bool {
        self.trip().is_some_and(|t| !t.is_service_run) && self.stop().is_some_and(|s| s.open_doors && s.stop_at_station && !s.is_virtual())
    }

    /// The stops on the path planned so far, the one it stands at (0) or runs to first.
    fn stop_points(&self) -> Vec<StopPoint<'_>> {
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
    fn stop_after(&self, s: f64) -> Option<f64> {
        self.stop_points().iter().map(|p| p.s).find(|&p| p > s)
    }

    /// Has it a way on from the stop it stands at, planned already?
    fn has_way_on(&self) -> bool {
        self.next_leg.is_some() || !self.ahead.is_empty()
    }

    /// Is the way on planned to a stop somewhere else? The next trip starting where the train
    /// stands is no way on: it may leave the other way.
    fn drives_on(&self) -> bool {
        self.next_leg.is_some() || self.ahead.iter().any(|l| !l.stays())
    }

    /// The first leg planned behind the stop becomes the next one.
    fn take_next(&mut self) {
        if self.next_leg.is_none() && self.ahead.front().is_some_and(|l| !l.stays()) {
            let leg = self.ahead.pop_front().unwrap();
            self.target = Some(self.target.unwrap_or(0.0) + leg.length);
            self.next_leg = Some(leg);
        }
    }

    /// Do passengers ride on from the current stop? Never on a service run, nor behind the last
    /// passenger stop of a trip (TrainAIController: everybody gets off there).
    fn carries_on(&self) -> bool {
        self.trip().is_some_and(|t| !t.is_service_run && self.stop_index + 1 < t.real.len() && !t.passengers_end_by(self.stop_index))
    }

    /// Drives the path from its front.
    fn take_path(&mut self, leg: &Leg) {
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
    fn section_departure(&self, key: StopKey) -> f64 {
        self.exit_departure(key).unwrap_or_else(|| self.stop_departure(key))
    }

    /// `section_departure` of a trip's last stop if the next trip starts elsewhere.
    fn exit_departure(&self, key: StopKey) -> Option<f64> {
        if key.real + 1 < self.chain[key.trip].real.len() {
            return None;
        }
        let next = self.chain.get(key.trip + 1).filter(|t| !t.real.is_empty())?;
        let last = self.stop_at(key);
        let platform = self.leg.as_ref().filter(|l| l.stop == key).map(|l| l.platform.as_str()).or(last.platform.as_deref())?;
        (!next.real_stop(0).is_where(last, platform)).then(|| self.stop_departure(StopKey { trip: key.trip + 1, real: 0 }) - EXIT_BEFORE)
    }

    /// The section it left its last stop in, while it is still there.
    fn exit(&self) -> Option<Exit> {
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
    /// Its driver has as long as at first to get on.
    fn start_idle(&mut self) {
        self.idle = 0.0;
        self.idle_odo = self.odo;
        self.idle_seen = self.odo;
        self.relieved = None;
    }

    pub fn is_hidden(&self) -> bool {
        self.trip().is_none_or(|t| t.hidden)
    }
}

/// The route section a train is still in after it left a trip's last stop: the game keeps its
/// departure time, so the signal behind it waits for that although the train is under way.
#[derive(Debug, Clone, Copy)]
struct Exit {
    stop: StopKey,
    departure: f64,
    /// where the section ends: the next main signal
    signal_odo: f64,
}

/// What a sign or main signal does to a train's limit when one of its bogies gets there.
#[derive(Debug, Clone, Copy)]
struct LimitChange {
    /// of the train's front, when the bogie is there
    odo: f64,
    kind: LimitKind,
    part: TrainPart,
    /// a higher limit counts from the first bogie on, not from the last one
    immediate: bool,
    limit: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TrainPart {
    /// a sign that ends every other limit
    Front,
    FirstBogie,
    LastBogie,
}

/// The limits of a train that signs and signals set (SpeedLimitType): each kind only changes its own.
#[derive(Debug, Clone, Copy, PartialEq)]
enum LimitKind {
    /// main signals and the boards that belong to them
    Signal,
    Sign,
    TempSign,
}

/// A speed limit sign or signal board on a segment.
#[derive(Debug, Clone, Copy)]
struct SignLimit {
    distance: f64,
    /// km/h
    limit: f64,
    kind: LimitKind,
    immediate: bool,
    supersedes: bool,
}

/// Is limit `new` higher than `current`? (None = no limit)
fn raises(current: Option<f64>, new: Option<f64>) -> bool {
    match (current, new) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(c), Some(n)) => n > c,
    }
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub spawned: u64,
    pub finished: u64,
    pub removed_stuck: u64,
    pub spawn_skipped: u64,
    /// trips not run because the same trip was on the way already
    pub spawn_twins: u64,
    /// found no room in time and tried again at the next stop
    pub spawn_moved: u64,
    /// stops passed without stopping
    pub stops_passed: u64,
    /// departures at which the signal kept the doors open
    pub signal_waits: u64,
    pub unroutable: u64,
    pub platform_fallback: u64,
    /// switches to an alternative platform while waiting (updateAlternativePlatform)
    pub platform_switches: u64,
    /// detours taken because the regular route stayed blocked (updateDetour)
    pub detours: u64,
    pub trips_done: u64,
    pub routes_set: u64,
    pub routes_cancelled: u64,
    pub routes_unmatched: u64,
    pub routes_partial: u64,
    pub signals_passed: u64,
    pub passed_without_route: u64,
    pub taken_over: u64,
    pub handed_back: u64,
    /// players who stood too long although they could go
    pub player_idle: u64,
    pub player_off_route: u64,
    pub player_jumps: u64,
    pub player_spads: u64,
    /// player trains that moved back (put back before a red signal)
    pub player_back: u64,
    /// trains moved up to their stop point after a player left them past their exit signal
    pub moved_up: u64,
    pub signal_limits: u64,
    pub one_block_aspects: u64,
    /// signals that show another aspect than the one chosen when their route was set
    pub aspects_settled: u64,
    pub turnarounds: u64,
    /// times a train had to wait for a route, by the game's reason
    pub route_waits: BTreeMap<&'static str, u64>,
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "spawned {}, finished {}, removed stuck {}, spawn skipped {}, same trip already running {}, spawn moved {}, stops passed {}, held by signal {}, unroutable {}, platform fallback {}, platform switches {}, detours {}, trips done {}, \
             routes set {} (cancelled {}, unmatched {}, partial {}), signals passed {} (without route {}), \
             taken over {}, handed back {}, idle players {}, player off route {}, jumps {}, SPADs {}, moved back {}, moved up {}, signal limits {}, one-block aspects {}, aspects changed before shown {}, turnarounds {}, route waits {:?}",
            self.spawned,
            self.finished,
            self.removed_stuck,
            self.spawn_skipped,
            self.spawn_twins,
            self.spawn_moved,
            self.stops_passed,
            self.signal_waits,
            self.unroutable,
            self.platform_fallback,
            self.platform_switches,
            self.detours,
            self.trips_done,
            self.routes_set,
            self.routes_cancelled,
            self.routes_unmatched,
            self.routes_partial,
            self.signals_passed,
            self.passed_without_route,
            self.taken_over,
            self.handed_back,
            self.player_idle,
            self.player_off_route,
            self.player_jumps,
            self.player_spads,
            self.player_back,
            self.moved_up,
            self.signal_limits,
            self.one_block_aspects,
            self.aspects_settled,
            self.turnarounds,
            self.route_waits
        )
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

fn conflicts(pieces: &[Piece], occupancy: &Occupancy, own_id: Option<u16>) -> Option<u16> {
    for &(seg, lo, hi) in pieces {
        if let Some(list) = occupancy.get(&seg) {
            for &(olo, ohi, tid) in list {
                if Some(tid) != own_id && lo < ohi - 0.01 && olo < hi - 0.01 {
                    return Some(tid);
                }
            }
        }
    }
    None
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

    fn emit(&mut self, t: u8, data: Data) {
        self.events.push((t, data));
    }

    // -- messages ------------------------------------------------------------------------

    /// The train's current trip as the game knows it: key of the game's timetable id, day
    /// of the day plan (the id's date prefix), 1-based index of the current stop.
    pub fn trip_fields(&self, train: &Train, mut d: Data) -> Data {
        match train.trip() {
            None => d.with("tripKey", "").with("tripDay", 0).with("stopIndex", 0),
            Some(trip) => {
                let index = trip.real.get(train.stop_index).map(|&k| k + 1).unwrap_or(0).min(255);
                d.set("tripKey", trip.game_key());
                d.set("tripDay", self.clock.date_of_day(train.day()));
                d.set("stopIndex", index);
                d
            }
        }
    }

    pub fn spawn_message(&self, train: &Train) -> Data {
        let trip = train.trip().unwrap_or(&train.chain[0]);
        let d = Data::new()
            .with("trainId", train.id)
            .with("line", &trip.line)
            .with("service", train.describe())
            .with("composition", &train.composition)
            .with("length", train.length)
            .with("hidden", if trip.hidden { 1 } else { 0 })
            .with("load", round_half_even(train.load) as i64)
            .with("baseComposition", &train.base_composition)
            .with("cars", train.cars.iter().map(|c| format!("{}={}", c.key, c.value)).collect::<Vec<_>>().join("\n"))
            .with("course", train.course as i64);
        self.trip_fields(train, d)
    }

    pub fn stop_message(&self, train: &Train) -> Data {
        let d = Data::new()
            .with("trainId", train.id)
            .with("doors", if train.doors == Doors::Open { 1 } else { 0 })
            .with("load", round_half_even(train.load) as i64);
        self.trip_fields(train, d)
    }

    pub fn route_message(train: &Train, e: &RouteEntry) -> Data {
        Data::new()
            .with("trainId", train.id)
            .with("signal", &e.signal)
            .with("route", e.route)
            .with("target", &e.target)
            .with("speed", e.tt.map(|v| round_half_even(v) as i64).unwrap_or(0))
            .with("aspectRoute", e.aspect.as_ref().map(|c| c.route.as_str()).unwrap_or(""))
            .with("onSight", e.on_sight as i64 | (e.allow_occupied as i64) << 1)
            .with("shownAspect", e.shown.as_deref().unwrap_or(""))
            .with("shownSpeed", e.shown_speed())
    }

    fn notify_stop(&mut self, train: &Train) {
        let d = self.stop_message(train);
        self.emit(msg::TRAIN_STOP, d);
    }

    fn notify_depart(&mut self, train: &Train) {
        self.emit(msg::TRAIN_DEPART, Data::new().with("trainId", train.id).with("load", round_half_even(train.load) as i64));
    }

    fn notify_route_set(&mut self, train: &Train, e: &RouteEntry) {
        self.emit(msg::ROUTE_SET, Self::route_message(train, e));
    }

    /// Tell the clients when the train runs to another platform than its timetable has, or than
    /// they know (another one, or the timetable's again).
    fn notify_platforms(&mut self, train: &mut Train) {
        let known = |key: StopKey| match train.platforms.iter().find(|p| p.0 == key) {
            Some((_, platform)) => Some(platform),
            None => train.stop_at(key).platform.as_ref(),
        };
        let legs = train.leg.iter().chain(&train.next_leg).chain(&train.ahead);
        let new: Vec<(StopKey, String)> = legs.filter(|l| known(l.stop).is_some_and(|p| *p != l.platform)).map(|l| (l.stop, l.platform.clone())).collect();
        for (key, platform) in new {
            let d = self.platform_message(train, key, &platform);
            self.emit(msg::TRAIN_PLATFORM, d);
            train.platforms.retain(|p| p.0 != key);
            train.platforms.push((key, platform));
        }
    }

    /// Tell the clients the depot tracks of a train's trips from this one on. Each game gives them out in its
    /// own dispatching, which starts with empty depots a few days ago: other ones than ours.
    fn notify_depot_tracks(&mut self, train: &mut Train, from: usize) {
        for (trip, timetable) in train.chain.iter().enumerate().skip(from) {
            for real in timetable.depot_stops() {
                if let Some(platform) = &timetable.real_stop(real).platform {
                    train.platforms.push((StopKey { trip, real }, platform.clone()));
                }
            }
        }
        for (key, platform) in train.platforms.iter().filter(|p| p.0.trip >= from) {
            let d = self.platform_message(train, *key, platform);
            self.events.push((msg::TRAIN_PLATFORM, d));
        }
    }

    fn platform_message(&self, train: &Train, key: StopKey, platform: &str) -> Data {
        let trip = &train.chain[key.trip];
        Data::new()
            .with("trainId", train.id)
            .with("tripKey", trip.game_key())
            .with("tripDay", self.clock.date_of_day(train.day_of(key.trip)))
            .with("stopIndex", (trip.real[key.real] + 1).min(255))
            .with("platform", platform)
    }

    /// The changed platforms from the train's current stop on, for a client that joins.
    pub fn platform_messages(&self, train: &Train) -> Vec<Data> {
        let now = (train.trip_index, train.stop_index);
        train.platforms.iter().filter(|p| (p.0.trip, p.0.real) >= now).map(|(key, platform)| self.platform_message(train, *key, platform)).collect()
    }

    fn notify_route_cancel(&mut self, train: &Train, e: &RouteEntry) {
        self.emit(msg::ROUTE_CANCEL, Data::new().with("trainId", train.id).with("signal", &e.signal));
    }

    // -- day plans -----------------------------------------------------------------------

    /// Load the circulations of yesterday (its last trains run on after midnight), today and
    /// tomorrow, as the game does (ControlCenter._generateTimetables).
    pub fn ensure_days(&mut self) {
        if !self.day_plans {
            return;
        }
        let today = self.clock.day_index();
        for day in today - 1..=today + 1 {
            if !self.loaded_days.contains(&day) {
                self.loaded_days.push(day);
                self.load_day(day);
            }
        }
    }

    fn load_day(&mut self, day: i64) {
        let date = self.clock.date_of_day(day);
        let all = self.data.trips_for(date);
        let courses = self.data.course_numbers(&all);
        let trips: Vec<Arc<Timetable>> = all
            .into_iter()
            .filter(|t| t.runs_at_density(self.density) && !t.real.is_empty())
            .collect();
        let chains = self.data.circulations(&trips);
        let places: HashMap<i64, i64> = trips.iter().zip(0..).map(|(t, i)| (t.id, i)).collect();
        self.list_length = self.list_length.max(trips.len() as i64);
        let now = self.clock.minutes;
        let (mut added, mut joined) = (0, 0);
        let n_chains = chains.len();
        // the trains of the day before that go on with a trip of this one, by the keys of both
        let mut go_on: HashMap<(String, String), u16> = HashMap::new();
        for train in self.pending.iter().chain(self.trains.values()).filter(|t| t.days.last() == Some(&(day - 1)) && t.trip().is_some()) {
            let last = train.chain.last().unwrap();
            if let Some(next) = self.data.next_day_trip(last) {
                go_on.entry((last.game_key(), next.game_key())).or_insert(train.id);
            }
        }
        for mut chain in chains {
            let before = self.data.day_before_trip(&chain[0]).map(|t| (t.game_key(), chain[0].game_key()));
            if let Some(id) = before.and_then(|keys| go_on.remove(&keys)) {
                self.join(id, chain, day, &places);
                joined += 1;
                continue;
            }
            // started before the server did: drop the trips already over
            while !chain.is_empty() && day as f64 * 1440.0 + chain[0].real_time(chain[0].real.len() - 1) <= now {
                chain.remove(0);
            }
            if chain.is_empty() {
                continue;
            }
            let course = courses.get(&chain[0].id).copied().unwrap_or(0);
            let mut train = self.new_train(chain, day, course);
            train.places = train.chain.iter().map(|t| places[&t.id]).collect();
            self.catch_up(&mut train, if self.started { SPAWN_UNTIL } else { 0.0 });
            self.pending.push(train);
            added += 1;
        }
        self.sort_pending();
        self.log.push(format!(
            "[Traffic] {}: {} trips in {} circulations, {} trains planned, {} run on from the day before",
            crate::dates::iso(date),
            trips.len(),
            n_chains,
            added,
            joined
        ));
    }

    /// A train of the day before goes on with these trips after midnight.
    fn join(&mut self, id: u16, mut chain: Vec<Arc<Timetable>>, day: i64, places: &HashMap<i64, i64>) {
        let running = self.trains.remove(&id);
        let on_map = running.is_some();
        let Some(mut train) = running.or_else(|| self.pending.iter().position(|t| t.id == id).map(|i| self.pending.swap_remove(i))) else { return };
        let from = train.chain.len();
        // both days have their own copy of the other's trip: link the ones that run
        let (last, first) = (train.chain[from - 1].id, chain[0].id);
        Arc::make_mut(train.chain.last_mut().unwrap()).followup_id = Some(first);
        Arc::make_mut(&mut chain[0]).source_id = Some(last);
        train.places.resize(from, 0);
        train.places.extend(chain.iter().map(|t| places[&t.id]));
        train.days.resize(from, day - 1);
        train.days.extend(std::iter::repeat(day).take(chain.len()));
        train.chain.extend(chain);
        train.ahead_end = false;
        train.ahead_from = f64::MIN;
        if on_map {
            self.notify_depot_tracks(&mut train, from);
            self.trains.insert(id, train);
        } else {
            self.pending.push(train);
        }
    }

    /// Only this train runs, from the given stop (index into the first trip's `real`) on, and no
    /// day plan (signalcheck.rs). `day`: day index its trips count from.
    pub fn run_only(&mut self, chain: Vec<Arc<Timetable>>, day: i64, stop: usize) -> u16 {
        self.day_plans = false;
        let mut train = self.new_train(chain, day, 0);
        train.stop_index = stop;
        let id = train.id;
        self.pending = vec![train];
        id
    }

    /// A train for a chain of trips; not on the map yet.
    fn new_train(&mut self, chain: Vec<Arc<Timetable>>, day: i64, course: u16) -> Train {
        let base_composition = self.pick_composition(&chain[0]);
        let composition = self.pick_repaint(&base_composition);
        let comp = self.composition_data(&composition, &base_composition);
        let id = self.next_id;
        self.next_id = self.next_id % 65535 + 1;
        let seed: u64 = self.rng.gen();
        Train {
            id,
            cars: vec![],
            course,
            days: vec![day; chain.len()],
            chain,
            composition,
            base_composition,
            length: comp.0,
            vmax: comp.1,
            rng: StdRng::seed_from_u64(seed),
            trip_index: 0,
            stop_index: 0,
            state: State::Pending,
            front: (0, 0.0),
            trail: vec![],
            rear_leads: false,
            cab_rear_leads: false,
            cab_change_at: 0.0,
            route: vec![],
            target: None,
            vias: vec![],
            speed: 0.0,
            odo: 0.0,
            eoa: 0.0,
            eoa_is_signal: false,
            reserved: vec![],
            locks: vec![],
            sign_limit: None,
            temp_limit: None,
            pending_limits: vec![],
            limits_from: None,
            signal_limit: None,
            depart_at: 0.0,
            exit: None,
            ready_at: 0.0,
            stopped_since: None,
            delay: 0.0,
            leg: None,
            blocked_by: None,
            load: 0.0,
            doors: Doors::Closed,
            closing_until: 0.0,
            door_time: comp.2,
            turning_until: 0.0,
            blocked_since: None,
            platforms: vec![],
            replan_at: 0.0,
            detour_at: 0.0,
            passed_stop: None,
            route_wait: None,
            on_sight_now: false,
            signal_wait: None,
            no_way_until: 0.0,
            signal_routes: vec![],
            held: vec![],
            recent_signals: vec![],
            driver: None,
            report: None,
            report_new: false,
            player_still: 0.0,
            idle: 0.0,
            idle_odo: 0.0,
            idle_seen: 0.0,
            relieved: None,
            turning: None,
            stray: 0.0,
            stray_for: None,
            furthest: 0.0,
            room_odo: f64::INFINITY,
            room_back: 0.0,
            passed_end: None,
            player_doors: false,
            parked: false,
            twin: false,
            next_leg: None,
            preclear_at: None,
            ahead: VecDeque::new(),
            ahead_end: false,
            places: Vec::new(),
            ahead_from: f64::MIN,
            switch_at: None,
            switch_until: f64::MIN,
            stop_odo: 0.0,
            short: 0.0,
            exit_behind: None,
            moving_up: None,
            reopens: false,
            turn_pending: false,
            departure_offsets: vec![],
            waiting_for: None,
        }
    }

    /// (length, top speed in m/s, s its doors take to close) of a composition.
    fn composition_data(&self, composition: &str, base: &str) -> (f64, f64, f64) {
        let known = &self.data.compositions;
        // a repaint missing from the game data: the base's size
        let comp = known.get(composition).filter(|c| c.length.is_some()).or_else(|| known.get(base)).cloned().unwrap_or_default();
        (
            comp.length.filter(|l| *l != 0.0).unwrap_or(100.0),
            comp.vmax.filter(|v| *v != 0.0).unwrap_or(60.0) * KMH,
            if comp.door_time > 0.0 { comp.door_time } else { crate::gamedata::door_time(std::iter::once("")) },
        )
    }

    /// Is a train of this composition possible now, with numbers no other train has?
    fn has_numbers_for(&self, composition: &str, base: &str) -> bool {
        let Some(all) = &self.data.composition_draws else { return true };
        let known = if self.data.compositions.contains_key(composition) { composition } else { base };
        let Some(draws) = all.get(known) else { return true };
        has_free_numbers(draws, &self.used_numbers())
    }

    /// (pool, number) of all cars on the map.
    fn used_numbers(&self) -> HashSet<(String, String)> {
        self.trains.values().flat_map(|t| &t.cars).map(|c| (c.pool.clone(), c.value.clone())).collect()
    }

    /// No numbers are left for the composition drawn for a train: one of its trip's others, as the
    /// game (ControlCenter._drawTrainCompositionWithFreeNumbers). False: none has any.
    fn pick_with_numbers(&mut self, train: &mut Train) -> bool {
        let Some(mut trip) = train.trip().map(|t| (**t).clone()) else { return false };
        trip.compositions.retain(|(name, weight)| *weight > 0.0 && self.has_numbers_for(name, name));
        if trip.compositions.is_empty() {
            return false;
        }
        let base = self.pick_composition(&trip);
        let repaint = self.pick_repaint(&base);
        train.composition = if self.has_numbers_for(&repaint, &base) { repaint } else { base.clone() };
        train.base_composition = base;
        (train.length, train.vmax, train.door_time) = self.composition_data(&train.composition, &train.base_composition);
        true
    }

    fn pick_composition(&mut self, trip: &Timetable) -> String {
        let mut items: Vec<(String, f64)> = trip.compositions.iter().filter(|(_, v)| *v > 0.0).cloned().collect();
        if items.is_empty() {
            items = trip.compositions.clone();
            if items.is_empty() {
                items = vec![(String::new(), 1.0)];
            }
        }
        let total: f64 = items.iter().map(|(_, v)| v.max(0.0)).sum();
        let total = if total == 0.0 { 1.0 } else { total };
        let mut r = self.rng.gen::<f64>() * total;
        for (k, v) in &items {
            r -= v.max(0.0);
            if r <= 0.0 {
                return k.clone();
            }
        }
        items.last().unwrap().0.clone()
    }

    /// One of the composition's repaints by weight, or the composition itself when the
    /// config has none for it (no random draw then: the traffic stays as without repaints).
    pub fn pick_repaint(&mut self, base: &str) -> String {
        let Some(items) = self.repaints.get(base).filter(|v| !v.is_empty()) else {
            return base.to_string();
        };
        let total: f64 = items.iter().map(|(_, w)| *w).sum();
        let mut r = self.rng.gen::<f64>() * total;
        for (name, w) in items {
            r -= *w;
            if r <= 0.0 {
                return name.clone();
            }
        }
        items.last().map(|(n, _)| n.clone()).unwrap_or_else(|| base.to_string())
    }

    /// Draw a train's car types and numbers (none: the game data has no draws for it).
    fn draw_cars(&mut self, composition: &str, base: &str) -> Vec<CarDraw> {
        let data = self.data.clone();
        // a repaint missing from the game data has the cars of its base
        let known = if data.compositions.contains_key(composition) { composition } else { base };
        let Some(draws) = data.composition_draws.as_ref().and_then(|d| d.get(known)) else { return vec![] };
        let mut used = self.used_numbers();
        let mut out = Vec::new();
        draw_list(draws, &mut self.car_rng, &mut used, &mut out);
        out
    }

    fn spawn_minute(train: &Train) -> f64 {
        train.stop_departure(train.stop_key()) - SPAWN_FROM
    }

    /// The trains that are due, in the order the game comes to them: it goes through its list of
    /// trips again and again (ControlCenter.dispatchTrainsAsync), 20 trips a frame, so where it
    /// is when they come due is chance.
    fn in_list_order(&mut self, due: &mut [Train]) {
        if due.len() < 2 {
            return;
        }
        let trips: i64 = self.list_length.max(1) * 3; // the day before, this one and the next
        let from = self.rng.gen_range(0..trips);
        due.sort_by_key(|t| (t.day() * self.list_length + t.places.get(t.trip_index).copied().unwrap_or(0) - from).rem_euclid(trips));
    }

    fn sort_pending(&mut self) {
        self.pending.sort_by(|a, b| Self::spawn_minute(a).total_cmp(&Self::spawn_minute(b)));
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

    /// The trains under way when the world starts: at the next stop they leave within 8 min,
    /// the next to leave first, and all parked ones (ControlCenter.onScenarioStartedAsync).
    /// Those without room get their turn as usual.
    fn spawn_at_start(&mut self, now: f64) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_by(|a, b| Self::spawn_minute(a).total_cmp(&Self::spawn_minute(b)));
        for mut train in pending {
            let until = train.stop_departure(train.stop_key()) - now;
            let trip = train.trip().unwrap();
            let parked = trip.is_parking && train.stop_index == 0 && until > 0.0 && train.day() as f64 * 1440.0 + trip.first_arrival() <= now;
            let ends_here = train.trip_index + 1 >= train.chain.len() && trip.is_last(train.stop_index);
            if (parked || ((0.0..SPAWN_AT_START).contains(&until) && !ends_here)) && !self.already_runs(&train) {
                match self.try_spawn(train) {
                    Err(Some(t)) => train = t,
                    _ => continue,
                }
            }
            self.catch_up(&mut train, SPAWN_UNTIL);
            self.pending.push(train);
        }
        self.sort_pending();
    }

    fn spawn_due(&mut self, now: f64) {
        if !std::mem::replace(&mut self.started, true) {
            self.spawn_at_start(now);
        }
        let (mut due, mut keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending).into_iter().partition(|t| Self::spawn_minute(t) <= now);
        self.in_list_order(&mut due);
        for mut train in due {
            let t0 = Self::spawn_minute(&train);
            // the game places no train at the end of its last trip, except parked ones
            let ends_here = train.trip_index + 1 >= train.chain.len() && train.trip().is_some_and(|t| !t.is_parking && t.is_last(train.stop_index));
            if ends_here {
                continue;
            }
            if now > t0 + SPAWN_FROM - SPAWN_UNTIL {
                // no room in time: once the departure is over, the next stop's turn
                // (ControlCenter.dispatchTrainsAsync, Timetable.getIsEnRoute)
                if now < t0 + SPAWN_FROM || self.spawn_further_on(&mut train) {
                    keep.push(train);
                }
                continue;
            }
            if self.already_runs(&train) {
                train.twin = true;
                keep.push(train);
                continue;
            }
            train.twin = false;
            match self.try_spawn(train) {
                Ok(()) => {}
                Err(Some(t)) => keep.push(t),
                Err(None) => {}
            }
        }
        self.pending = keep;
        self.sort_pending();
    }

    /// Is the trip, or one of up to four before or after it, under way with another train
    /// (ControlCenter.hasAlreadySpawnedTrain)? The game tells trips apart by their first and
    /// last station and time, so of two equal ones only one runs.
    fn already_runs(&self, train: &Train) -> bool {
        let Some(trip) = train.trip() else { return false };
        // with their days: the links go over midnight
        let link = |t: &Timetable, day: i64, on: bool| {
            let next = self.data.timetables.get(&if on { t.followup_id } else { t.source_id }?)?;
            Some((next, if on { day + t.days_until(next) } else { day - next.days_until(t) }))
        };
        let linked = |on: bool| std::iter::successors(Some((trip, train.day())), move |&(t, day)| link(t, day, on)).take(5).map(|(t, day)| (day, t.game_key()));
        let mut keys: HashSet<(i64, String)> = linked(false).chain(linked(true)).collect();
        keys.extend((train.trip_index..train.chain.len()).take(5).map(|i| (train.day_of(i), train.chain[i].game_key())));
        self.trains.values().any(|o| o.trip().is_some_and(|t| keys.contains(&(o.day(), t.game_key()))))
    }

    /// Its stop's departure passed without room for the train: it may appear at the next stop,
    /// at a trip's last one only if another trip follows. False: none left.
    fn spawn_further_on(&mut self, train: &mut Train) -> bool {
        train.stop_index += 1;
        let more = train.trip_index + 1 < train.chain.len();
        if train.trip().is_some_and(|t| train.stop_index < t.real.len() && (more || !t.is_last(train.stop_index))) {
            self.stats.spawn_moved += !train.twin as u64;
            return true;
        }
        self.skip_trip(train)
    }

    /// The first trip could not start: try the next trip of the chain. False when none is left.
    fn skip_trip(&mut self, train: &mut Train) -> bool {
        if train.twin {
            self.stats.spawn_twins += 1;
        } else {
            self.stats.spawn_skipped += 1;
            self.problems.push(format!("{}: could not place {}, skipped", self.clock, train.describe()));
        }
        train.trip_index += 1;
        train.stop_index = 0;
        if train.trip().is_none() {
            return false;
        }
        self.catch_up(train, SPAWN_UNTIL);
        true
    }

    /// A trip already under way (server start, skipped predecessor): appear at its next stop.
    /// `ahead`: minutes there must be left until its departure.
    fn catch_up(&self, train: &mut Train, ahead: f64) {
        let limit = self.clock.minutes + ahead;
        let n = train.n_real();
        while train.stop_index + 1 < n && train.stop_departure(train.stop_key()) < limit {
            train.stop_index += 1;
        }
    }

    fn spec_of(&self, train: &Train, key: StopKey) -> StopSpec {
        let s = train.stop_at(key);
        StopSpec { station: s.station.clone(), platform: s.platform.clone(), alts: s.alt_platforms.clone(), any_platform: false, via: self.router.segments_of(&s.via), direction: None, key }
    }

    /// The platform direction (1 or 2) a trip arrives in at each of its stops
    /// (Timetable.getInitialDirection): the direction of the first stop from which the second
    /// is nearer (Station.getDirectionForSpawning), unless the map gives one, then the same
    /// until a stop where the train changes ends. None where the game's rule has no answer
    /// (no way to the second stop, not on the map).
    pub fn stop_directions(&self, trip: &Timetable) -> Option<Vec<usize>> {
        let first = trip.stops.first()?;
        let mut last = match trip.stops.get(1) {
            None => first.direction?,
            Some(second) => {
                // both platforms' aim points of the same direction, whatever the train's length
                let length = |direction| {
                    let from = self.router.stop_position(&first.station, first.platform.as_deref()?, direction, None)?;
                    let to = self.router.stop_position(&second.station, second.platform.as_deref()?, direction, None)?;
                    self.router.path(from, to).map(|(length, _)| length)
                };
                let direction = match (length(1), length(2)) {
                    (Some(one), Some(two)) => if one < two { 1 } else { 2 },
                    (Some(_), None) => 1,
                    (None, Some(_)) => 2,
                    (None, None) => first.direction.map(|d| if first.turn_around { 3 - d } else { d })?,
                };
                // the way out of the first stop; the train came in the other way if it turns there
                if first.turn_around { 3 - direction } else { direction }
            }
        };
        let mut out = Vec::with_capacity(trip.stops.len());
        for stop in &trip.stops {
            last = stop.direction.unwrap_or(last);
            out.push(last);
            if stop.turn_around {
                last = 3 - last;
            }
        }
        Some(out)
    }

    /// The platform directions a train appears with at its current stop: the way it came in
    /// (Timetable.getFirstArrivalDirection: also by the trips before, while they are at the same
    /// platform) and the way round of this stop (Timetable.getDirectionForStop).
    fn spawn_directions(&self, train: &Train) -> Option<(usize, usize)> {
        let mut trip = train.trip()?.clone();
        let mut index = *trip.real.get(train.stop_index)?;
        let mut directions = self.stop_directions(&trip)?;
        let current = directions[index];
        let mut arrived = current;
        let here = (trip.stops[index].station.clone(), trip.stops[index].platform.clone());
        for _ in 0..100 {
            if index == 0 {
                let Some(source) = trip.source_id.and_then(|id| self.data.timetables.get(&id)).cloned() else { break };
                let Some(before) = self.stop_directions(&source) else { break };
                (trip, directions) = (source, before);
                index = trip.stops.len();
            }
            index -= 1;
            let stop = &trip.stops[index];
            if (&stop.station, &stop.platform) != (&here.0, &here.1) {
                break;
            }
            arrived = directions[index];
        }
        Some((arrived, current))
    }

    /// Can the game lock the platform's route for a new train (_spawn_lockPlatformRoute): from the
    /// signal behind it (or its place, without one in range) to the next one ahead where a route
    /// can end, where the switches lead now? Without one ahead it does not appear. On track
    /// without routes only its place counts.
    fn platform_route_free(&self, id: u16, pos: Pos, trail: &[SegId], length: f64, place: &[Piece], occupancy: &Occupancy) -> bool {
        let mut pieces = place.to_vec();
        if !self.is_independent(pos) {
            let tail = self.router.tail_of(pos, trail, length);
            let rear = tail.last().and_then(|&(seg, lo, _)| Some((self.router.reverse(seg)?, self.router.length(seg) - lo)));
            pieces.extend(rear.and_then(|rear| self.way_to_end_signal(rear, SPAWN_BEHIND)).unwrap_or_default());
            let Some(ahead) = self.way_to_end_signal(pos, SPAWN_AHEAD) else { return false };
            pieces.extend(ahead);
        }
        !taken(&pieces, occupancy, id) && !self.held_by_others(&pieces, id, &[]) && self.lock_conflict(id, &pieces, &[]).is_none()
    }

    /// The track to the next signal where a route can end, where the switches lead now
    /// (ControlCenter.findTerminatingSignal).
    fn way_to_end_signal(&self, from: Pos, range: f64) -> Option<Vec<Piece>> {
        let (mut seg, mut lo) = (from.0, (from.1 - SPAWN_SIGNAL_OVERRUN).max(0.0));
        let mut left = range + from.1 - lo;
        let mut pieces = Vec::new();
        for _ in 0..SPAWN_SEGMENTS {
            let ends = self.end_signals.get(&seg).map_or(&[][..], |v| v.as_slice());
            if let Some(&d) = ends.iter().find(|&&d| d >= lo) {
                pieces.push(self.router.canonical_piece(seg, lo, d));
                return (d - lo <= left).then_some(pieces);
            }
            let length = self.router.length(seg);
            pieces.push(self.router.canonical_piece(seg, lo, length));
            left -= length - lo;
            if left < 0.0 {
                return None;
            }
            (seg, lo) = (self.switches.next(seg)?, 0.0);
        }
        None
    }

    /// Ok: spawned; Err(Some): keep waiting; Err(None): dropped.
    fn try_spawn(&mut self, mut train: Train) -> Result<(), Option<Train>> {
        if !self.has_numbers_for(&train.composition, &train.base_composition) && !self.pick_with_numbers(&mut train) {
            return Err(Some(train)); // until another train is gone
        }
        let key = train.stop_key();
        let first = self.spec_of(&train, key);
        // the game: only the way round the train came in, on the timetable's platform, then the
        // alternatives (ControlCenter._spawnTrainForTimetableAsync)
        let directions = self.spawn_directions(&train);
        let mut options: Vec<(f64, bool, String, usize, Pos)> = Vec::new();
        if let Some((arrived, _)) = directions {
            for (i, platform) in first.platforms().into_iter().enumerate() {
                if let Some(pos) = self.router.stop_position(&first.station, &platform, arrived, Some(train.length)) {
                    options.push((i as f64, i > 0, platform, arrived, pos));
                }
            }
        } else {
            // no direction by the game's rule (its data is not complete): the shortest way on
            for (platform, direction, pos) in self.router.stop_candidates(&first.station, &first.platforms(), Some(train.length)) {
                let mut cost = 0.0;
                if train.stop_index + 1 < train.n_real() {
                    let next = self.spec_of(&train, StopKey { trip: key.trip, real: key.real + 1 });
                    let mut best: Option<f64> = None;
                    for (_p, _d, npos) in self.router.stop_candidates(&next.station, &next.platforms(), Some(train.length)) {
                        if let Some((len, _)) = self.router.path(pos, npos) {
                            if best.is_none_or(|b| len < b) {
                                best = Some(len);
                            }
                        }
                    }
                    cost = best.unwrap_or(1e9);
                }
                let alt = Some(&platform) != first.platform.as_ref();
                options.push((cost, alt, platform, direction, pos));
            }
        }
        if options.is_empty() {
            self.stats.unroutable += 1;
            self.problems.push(format!(
                "{}: {}: first stop {}/{} not on the map",
                self.clock,
                train.describe(),
                first.station,
                first.platform.as_deref().unwrap_or("?")
            ));
            return if self.skip_trip(&mut train) { Err(Some(train)) } else { Err(None) };
        }
        options.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(&b.3))
                .then(a.4 .0.cmp(&b.4 .0))
                .then(a.4 .1.total_cmp(&b.4 .1))
        });
        let occupancy = self.occupancy(None);
        for (_cost, _alt, platform, direction, pos) in options {
            let trail = self.router.trail_behind(pos, train.length);
            let pieces: Vec<Piece> = self
                .router
                .tail_of(pos, &trail, train.length)
                .into_iter()
                .map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi))
                .collect();
            if conflicts(&pieces, &occupancy, None).is_some() || !self.platform_route_free(train.id, pos, &trail, train.length, &pieces, &occupancy) {
                continue;
            }
            train.front = pos;
            train.trail = trail;
            train.rear_leads = direction == 2;
            train.route = vec![pos.0];
            train.leg = Some(Leg { segments: Arc::new(vec![pos.0]), length: 0.0, stop: key, reverse_first: false, platform, direction, vias: vec![], stranded: false });
            train.target = Some(0.0);
            train.state = State::Dwell;
            train.speed = 0.0;
            train.odo = 0.0;
            train.eoa = 0.0;
            let now = self.clock.minutes;
            train.ready_at = now;
            train.depart_at = train.stop_departure(key);
            train.stopped_since = Some(now);
            self.schedule_preclear(&mut train);
            // the trip before it ended here the other way round: appears turned already
            if directions.is_some_and(|(arrived, current)| arrived != current) {
                self.reverse(&mut train);
            }
            if train.stop().is_some_and(|s| s.turn_around) && train.stop_index + 1 < train.n_real() {
                train.turn_pending = self.needs_turn(&train); // changes ends at this stop, as after arriving
            } else {
                self.turn_at_stop(&mut train, now); // appears the right way round
                (train.turning_until, train.ready_at) = (0.0, now);
            }
            train.cab_rear_leads = train.rear_leads;
            if train.stop_index > 0 && train.carries_on() {
                // appears under way (server start): people on board
                train.load = self.boarding(&mut train) * 1.5;
            }
            self.stats.spawned += 1;
            train.cars = self.draw_cars(&train.composition, &train.base_composition);
            let m = self.spawn_message(&train);
            self.emit(msg::TRAIN_SPAWN, m);
            self.notify_depot_tracks(&mut train, 0);
            if train.boards_at_stop() {
                self.open_doors(&mut train, false);
            } else {
                self.notify_stop(&train); // no doors, but it stands there: parked trains are dark
            }
            self.trains.insert(train.id, train);
            return Ok(());
        }
        Err(Some(train))
    }

    fn remove(&mut self, train: &mut Train, reason: RemoveReason) {
        // its routes stay locked for their release time, as in the game
        let now = self.clock.minutes;
        let release = train.held.last().map_or(DEFAULT_RELEASE, |h| h.release);
        let pieces = self.train_pieces(train);
        for mut h in std::mem::take(&mut train.held) {
            h.left_at.get_or_insert(now);
            if self.still_held(&h) {
                self.gone.push(h);
            }
        }
        self.gone.push(Held { pieces, locks: train.locks.iter().map(|l| l.0).collect(), signal_odo: 0.0, end_odo: 0.0, release, left_at: Some(now), turned: false });
        train.state = State::Done;
        train.reserved.clear();
        train.locks.clear();
        match reason {
            RemoveReason::Finished => self.stats.finished += 1,
            RemoveReason::Stuck => {
                self.stats.removed_stuck += 1;
                let other = train.blocked_by.and_then(|b| self.trains.get(&b));
                let place = train
                    .leg
                    .as_ref()
                    .map(|l| format!("{}/{}", train.stop_at(l.stop).station, l.platform))
                    .unwrap_or_else(|| "?".into());
                let blocker = match other {
                    Some(o) => format!(
                        "{} ({}, {}, seg {}, blocked by {})",
                        o.id,
                        o.describe(),
                        format!("{:?}", o.state).to_lowercase(),
                        o.front.0,
                        o.blocked_by.map_or("None".into(), |b| b.to_string())
                    ),
                    None => train.blocked_by.map_or("None".into(), |b| b.to_string()),
                };
                self.problems.push(format!(
                    "{}: removed stuck train {} ({}) at seg {} {:.0} m, to {} {} m, EOA {:.0} m, blocked by {}",
                    self.clock,
                    train.id,
                    train.describe(),
                    train.front.0,
                    train.front.1,
                    place,
                    train.target.map(|t| format!("{t:.0}")).unwrap_or_else(|| "None".into()),
                    train.eoa - train.odo,
                    blocker
                ));
            }
        }
        self.emit(msg::TRAIN_REMOVE, Data::new().with("trainId", train.id).with("reason", reason as i64));
    }

    // -- occupancy and reservations ------------------------------------------------------

    /// The track under the train.
    fn stands_on(&self, train: &Train) -> Vec<Piece> {
        let under = self.router.tail_of(train.front, &train.trail, train.length);
        under.into_iter().map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi)).collect()
    }

    /// Physical pieces a train occupies or has reserved.
    fn train_pieces(&self, train: &Train) -> Vec<Piece> {
        let mut pieces = self.stands_on(train);
        pieces.extend(train.reserved.iter().map(|&(s, lo, hi, _)| (s, lo, hi)));
        pieces
    }

    fn occupancy(&self, extra: Option<&Train>) -> Occupancy {
        let mut occ: Occupancy = HashMap::new();
        for train in self.trains.values().chain(extra) {
            for (seg, lo, hi) in self.train_pieces(train) {
                occ.entry(seg).or_default().push((lo, hi, train.id));
            }
        }
        occ
    }

    /// Physical pieces of the route between route distances s_from and s_to, with the
    /// odometer value where the front leaves each piece.
    fn pieces_along(&self, train: &Train, s_from: f64, s_to: f64) -> Vec<(SegId, f64, f64, f64)> {
        let mut out = Vec::new();
        let mut s = -train.front.1;
        for &seg in &train.route {
            let length = self.router.length(seg);
            let (a, b) = (s_from.max(s), s_to.min(s + length));
            if b > a + 1e-6 {
                let (lo, hi) = (a - s, b - s);
                let (cseg, clo) = self.router.canonical(seg, lo);
                let (_, chi) = self.router.canonical(seg, hi);
                out.push((cseg, clo.min(chi), clo.max(chi), train.odo + b));
            }
            s += length;
            if s >= s_to {
                break;
            }
        }
        out
    }

    /// Route distance of the next block boundary after s_from: a main signal, a stop point
    /// or the end of the route. Returns (distance, is_signal).
    fn next_boundary(&self, train: &Train, s_from: f64) -> (f64, bool) {
        let mut s = -train.front.1;
        let end = train.stop_points().last().map_or_else(|| self.route_length(train), |p| p.s);
        let limit = train.stop_after(s_from + 0.5).unwrap_or(end);
        for &seg in &train.route {
            for &d in self.block_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                let sd = s + d;
                if sd > s_from + SIGNAL_MARGIN + 1.0 && sd <= limit - SIGNAL_AT_STOP {
                    return (sd, true);
                }
            }
            s += self.router.length(seg);
            if s > limit {
                break;
            }
        }
        (limit, false)
    }

    fn route_length(&self, train: &Train) -> f64 {
        train.route.iter().map(|&s| self.router.length(s)).sum::<f64>() - train.front.1
    }

    /// Extend the movement authority by one block if it is free.
    fn request_authority(&mut self, train: &mut Train, occupancy: &mut Occupancy) -> bool {
        let s_eoa = train.eoa - train.odo;
        let (mut s_end, mut is_signal) = self.next_boundary(train, s_eoa.max(0.0));
        if s_end <= s_eoa + 0.5 {
            train.blocked_by = None;
            train.waiting_for = None;
            return false;
        }
        if self.too_many_blocks(train, s_eoa.max(0.0), s_end) {
            // asked first: it spares the look at the track most of the time
            train.blocked_by = None;
            if train.waiting_for != Some("maxBlocksAhead") {
                *self.stats.route_waits.entry("maxBlocksAhead").or_default() += 1;
            }
            train.waiting_for = Some("maxBlocksAhead");
            return false;
        }
        let mut pieces = self.pieces_along(train, s_eoa.max(0.0), s_end);
        let bare = |pieces: &[(SegId, f64, f64, f64)]| -> Vec<Piece> { pieces.iter().map(|&(s, lo, hi, _)| (s, lo, hi)).collect() };
        let mut plain = bare(&pieces);
        let blocker = conflicts(&plain, occupancy, Some(train.id));
        train.blocked_by = blocker;
        if blocker.is_some() {
            let Some(end) = self.on_sight_end(train, s_eoa.max(0.0), s_end) else { return false };
            pieces = self.pieces_along(train, s_eoa.max(0.0), end);
            plain = bare(&pieces);
            if conflicts(&plain, occupancy, Some(train.id)).is_some() {
                return false; // the track before that train is not free either
            }
            (s_end, is_signal) = (end, false);
        }
        let extra = self.block_locks(train, s_eoa.max(0.0), s_end);
        let extra_locks: Vec<Lock> = extra.iter().map(|l| l.0).collect();
        let (route_track, route_locks) = self.whole_routes(train, s_eoa.max(0.0), s_end);
        let conflict = self.lock_conflict(train.id, &plain, &extra_locks);
        let conflict = conflict.or_else(|| match blocker {
            // on sight: the other train is on the track, but no route may be locked there
            // (RouteSection.canSetRoute, ControlCenter.canLockRoute)
            Some(other) => {
                let whole: Vec<Piece> = route_track.iter().copied().chain(route_locks.iter().map(|l| l.0)).collect();
                self.held_by_others(&whole, train.id, &[]).then_some(other)
            }
            None => self.lock_conflict(train.id, &route_track, &route_locks),
        });
        if let Some(other) = conflict {
            let why = if self.held_by_others(&plain, train.id, &[]) { "track locked" } else { "flank or crossing locked" };
            if train.waiting_for != Some(why) {
                *self.stats.route_waits.entry(why).or_default() += 1;
            }
            train.blocked_by = Some(other);
            train.waiting_for = Some(why);
            return false;
        }
        let waiting = self.clearance_denied(train, s_eoa.max(0.0), s_end, &plain, occupancy);
        if waiting.is_some() && waiting != train.waiting_for {
            *self.stats.route_waits.entry(waiting.unwrap()).or_default() += 1;
        }
        train.waiting_for = waiting;
        if waiting.is_some() {
            return false;
        }
        for &(s, lo, hi, _) in &pieces {
            occupancy.entry(s).or_default().push((lo, hi, train.id));
        }
        train.reserved.extend(pieces);
        for (&(seg, lo, hi), protection) in plain.iter().map(|p| (p, false)).chain(extra.iter().map(|l| (&l.0 .0, l.0 .1))) {
            self.locks.entry(seg).or_default().push((lo, hi, train.id, protection));
        }
        let odo = train.odo;
        train.locks.extend(extra.into_iter().map(|(lock, s)| (lock, odo + s)));
        let known = train.signal_routes.len();
        train.on_sight_now = blocker.is_some();
        self.set_routes(train, s_eoa, s_end);
        train.on_sight_now = false;
        if train.signal_routes.len() > known {
            self.upgrade_aspects(train, known, s_end);
        }
        train.eoa = train.odo + s_end;
        train.eoa_is_signal = is_signal;
        true
    }

    /// The block from s_from to s_to belongs to the last route into a stop with allowOnSight, and
    /// a train is on it: how far this one may go, to ON_SIGHT_GAP behind that train. The game
    /// leaves it to the driver to stop there; here the trains must not run into each other.
    fn on_sight_end(&mut self, train: &Train, s_from: f64, s_to: f64) -> Option<f64> {
        let points = train.stop_points();
        let stop = points.iter().find(|p| p.s >= s_to - 0.01).filter(|p| train.stop_at(p.key).allow_on_sight)?;
        if self.route_signals_between(train, s_to - 0.5, stop.s - SIGNAL_AT_STOP) > 0 {
            return None;
        }
        self.physical_occupancy(train);
        let physical = self.physical.as_ref().unwrap();
        let mut body = f64::INFINITY;
        let mut s = -train.front.1;
        for &seg in &train.route {
            let length = self.router.length(seg);
            let (a, b) = (s_from.max(s), s_to.min(s + length));
            if b > a {
                let (cseg, from) = self.router.canonical(seg, a - s);
                let (_, to) = self.router.canonical(seg, b - s);
                for &(lo, hi, id) in physical.get(&cseg).into_iter().flatten() {
                    if id != train.id && lo < from.max(to) - 0.01 && from.min(to) < hi - 0.01 {
                        let near = if to >= from { (lo - from).max(0.0) } else { (from - hi).max(0.0) };
                        body = body.min(a + near);
                    }
                }
            }
            s += length;
            if s >= s_to {
                break;
            }
        }
        // the signals of these routes have to be before its end
        let last = self.block_route_signals(train, s_from, s_to).last().map_or(s_from, |x| x.0.max(s_from));
        Some(body - ON_SIGHT_GAP).filter(|end| end.is_finite() && *end > last + 1.0)
    }

    fn release_behind(&self, train: &mut Train) {
        let tail_odo = train.odo - train.length;
        train.reserved.retain(|p| p.3 > tail_odo);
        train.locks.retain(|l| l.1 > tail_odo);
        train.signal_routes.retain(|e| e.odo > tail_odo);
        let now = self.clock.minutes;
        for h in train.held.iter_mut().filter(|h| !h.turned && h.left_at.is_none() && h.end_odo <= tail_odo + END_TO_BOGIE) {
            h.left_at = Some(now);
        }
        if train.held.iter().any(|h| h.turned && h.left_at.is_none()) {
            // one after the other from the start of the route, as the game checks them
            // (RouteSection._checkHasTrainLeftAnySubsection)
            let on = self.stands_on(train);
            for h in train.held.iter_mut().filter(|h| h.turned && h.left_at.is_none()) {
                if h.pieces.iter().any(|p| on.iter().any(|o| o.0 == p.0 && o.1.max(p.1) < o.2.min(p.2) - 0.01)) {
                    break;
                }
                h.left_at = Some(now);
            }
        }
        // the track of the parts just left is free although the tail may still be in the same
        // segment (a train parked just clear of a switch); `held` keeps it a moment longer
        let cut = train.held.iter().filter(|h| !h.turned && h.left_at.is_some()).map(|h| h.end_odo).fold(f64::MIN, f64::max);
        train.reserved.retain(|p| p.3 > cut);
        for (seg, lo, hi, end) in train.reserved.iter_mut() {
            let rest = *end - cut;
            if rest >= *hi - *lo {
                continue;
            }
            let Some(&directed) = train.trail.iter().rev().find(|&&s| self.router.canonical(s, 0.0).0 == *seg) else { continue };
            if directed == *seg {
                *lo = *hi - rest;
            } else {
                *hi = *lo + rest;
            }
        }
        train.held.retain(|h| self.still_held(h));
    }

    /// Is a train only held up by one that waits for its departure time, or by trains that
    /// wait behind such a one? The game lets it wait as long as that takes. Not behind a
    /// parked train: that one may stand there until the morning.
    fn waits_for_timetable(&self, train: &Train, now: f64) -> bool {
        if train.exit().is_some_and(|e| e.departure > now) {
            return true; // in a siding, for its next trip
        }
        let mut seen = vec![train.id];
        let mut next = train.blocked_by;
        while let Some(o) = next.filter(|id| !seen.contains(id)).and_then(|id| self.trains.get(&id)) {
            if o.exit().is_some_and(|e| e.departure > now) {
                return true;
            }
            if o.state == State::Dwell && o.driver.is_none() && o.depart_at > now {
                return !o.trip().is_some_and(|t| t.is_parking);
            }
            seen.push(o.id);
            next = o.blocked_by;
        }
        false
    }

    /// The extra locks of a route over these segments (crossings.rs), with the index of the
    /// segment the train has to leave to release each.
    fn path_locks(&self, path: &[SegId]) -> Vec<(Lock, usize)> {
        self.crossings.locks(path, &|s| self.router.length(s), &|s, lo, hi| self.router.canonical_piece(s, lo, hi))
    }

    /// The extra locks of the block from s_a to s_b of the train's route, each with the
    /// route distance its tail has to pass to release it (the end of the segment that needs
    /// it). Only the part from a route signal on is a route of the game (a train set down
    /// on the track has none; one at a platform stops a few metres before its signal).
    fn block_locks(&self, train: &Train, s_b: f64, s_end: f64) -> Vec<(Lock, f64)> {
        let signals = self.signals_along(train, s_b - 1.0, s_end - 0.5);
        let Some(first) = signals.iter().filter(|x| x.2 && !self.map.signals[x.1].routes.is_empty()).map(|x| x.0).reduce(f64::min) else {
            return vec![];
        };
        let (s_a, s_b) = (first.max(s_b - 1.0), s_end);
        let mut s = -train.front.1;
        let (mut path, mut ends) = (Vec::new(), Vec::new());
        for &seg in &train.route {
            let length = self.router.length(seg);
            if s + length > s_a + 1e-6 && s < s_b - 1e-6 {
                path.push(seg);
                ends.push((s + length).min(s_b));
            }
            s += length;
            if s >= s_b {
                break;
            }
        }
        self.path_locks(&path).into_iter().map(|(lock, i)| (lock, ends[i])).collect()
    }

    /// All that the routes set with the block from s_from to s_to lock: the whole routes, also
    /// where they go on behind the block (to the signal after a stop). The game sets a route
    /// only when all of it can be locked (RouteSection.canSetRoute).
    fn whole_routes(&self, train: &Train, s_from: f64, s_to: f64) -> (Vec<Piece>, Vec<Lock>) {
        let (mut track, mut locks) = (Vec::new(), Vec::new());
        for (s_sig, sig) in self.block_route_signals(train, s_from, s_to) {
            let mut s = -train.front.1;
            let at = train.route.iter().position(|&seg| {
                let here = self.map.signals[sig].segment == Some(seg) && (s + self.map.signals[sig].distance - s_sig).abs() < 0.01;
                s += self.router.length(seg);
                here
            });
            let Some((index, _)) = at.and_then(|i| self.match_route(sig, &train.route[i..], Self::shunts_to(train, s_sig))) else { continue };
            track.extend(self.route_pieces(sig, index));
            locks.extend(self.path_locks(&self.map.signals[sig].routes[index - 1].segments).into_iter().map(|l| l.0));
        }
        (track, locks)
    }

    /// All trains' locks: their reserved track and the extra locks, and all that their routes'
    /// parts keep until the whole train has left them and the release time is over
    /// (RouteSection.onTrainHasLeftSubsection).
    fn all_locks(&self) -> HashMap<SegId, Vec<(f64, f64, u16, bool)>> {
        let mut all: HashMap<SegId, Vec<(f64, f64, u16, bool)>> = HashMap::new();
        for t in self.trains.values() {
            for &(seg, lo, hi, _) in &t.reserved {
                all.entry(seg).or_default().push((lo, hi, t.id, false));
            }
            for &(((seg, lo, hi), protection), _) in &t.locks {
                all.entry(seg).or_default().push((lo, hi, t.id, protection));
            }
        }
        let held = self.trains.values().flat_map(|t| t.held.iter().map(move |h| (t.id, h)));
        for (id, h) in held.chain(self.gone.iter().map(|h| (GONE, h))).filter(|(_, h)| self.still_held(h)) {
            for (&(seg, lo, hi), protection) in h.pieces.iter().map(|p| (p, false)).chain(h.locks.iter().map(|l| (&l.0, l.1))) {
                all.entry(seg).or_default().push((lo, hi, id, protection));
            }
        }
        all
    }

    /// Another train whose locks conflict with these (ControlCenter.canLockRoute: two
    /// protection locks do not).
    fn lock_conflict(&self, own: u16, track: &[Piece], extra: &[Lock]) -> Option<u16> {
        let ours = track.iter().map(|p| (p, false)).chain(extra.iter().map(|l| (&l.0, l.1)));
        for (&(seg, lo, hi), protection) in ours {
            for &(olo, ohi, id, oprot) in self.locks.get(&seg).into_iter().flatten() {
                if id != own && !(protection && oprot) && lo < ohi - 0.01 && olo < hi - 0.01 {
                    return Some(id);
                }
            }
        }
        None
    }

    /// The parts in which the game releases a route behind the train
    /// (RouteSection.initialize): up to each main signal on the way and each one of the
    /// other direction where routes start, if at least 15 m apart.
    fn hold_route(&self, train: &mut Train, sig: usize, index: usize, odo: f64) {
        let signal = &self.map.signals[sig];
        let route = &signal.routes[index - 1];
        let Some(end) = route.target_distance else { return };
        let mut cuts = Vec::new();
        let last = route.segments.len().saturating_sub(1);
        // metres from the signal to the start of the segment
        let mut s = -signal.distance;
        let on = |seg: SegId| self.map.signals_by_segment.get(&seg).into_iter().flatten().map(|&i| &self.map.signals[i]);
        let total = route.segments[..last].iter().map(|&x| self.router.length(x)).sum::<f64>() - signal.distance + end;
        for &seg in &route.segments {
            let length = self.router.length(seg);
            cuts.extend(on(seg).filter(|x| x.main).map(|x| (s + x.distance, false)));
            if let Some(back) = self.router.reverse(seg) {
                cuts.extend(on(back).filter(|x| x.main && x.terminates_route && !x.routes.is_empty()).map(|x| (s + length - x.distance, true)));
            }
            s += length;
        }
        cuts.retain(|c: &(f64, bool)| c.0 > 0.01 && c.0 < total - 0.01);
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        // no part under 15 m; a signal of the other direction then takes the place of those before
        let length = |n: usize| cuts[n].0 - if n > 0 { cuts[n - 1].0 } else { 0.0 };
        let mut keep: Vec<bool> = (0..cuts.len()).map(|n| length(n) >= 15.0).collect();
        for n in (0..cuts.len()).filter(|&n| cuts[n].1 && length(n) < 15.0) {
            let mut sum = length(n);
            for k in (0..n).rev() {
                sum += length(k);
                keep[k] = false;
                if sum > 15.0 {
                    break;
                }
            }
            keep[n] = sum > 10.0;
        }
        let ends = cuts.iter().zip(keep).filter(|c| c.1).map(|c| c.0 .0).chain([total]);
        let mut from = 0.0;
        for to in ends {
            let (mut s, mut pieces) = (-signal.distance, Vec::new());
            for &seg in &route.segments {
                let length = self.router.length(seg);
                let (lo, hi) = ((from - s).max(0.0), (to - s).min(length));
                if hi > lo {
                    pieces.push(self.router.canonical_piece(seg, lo, hi));
                }
                s += length;
            }
            let path: Vec<SegId> = {
                let mut s = -signal.distance;
                let mut v = Vec::new();
                for &seg in &route.segments {
                    let length = self.router.length(seg);
                    if s + length > from && s < to {
                        v.push(seg);
                    }
                    s += length;
                }
                v
            };
            let locks = self.path_locks(&path).into_iter().map(|l| l.0).collect();
            train.held.push(Held { pieces, locks, signal_odo: odo, end_odo: odo + to, release: self.release_times[sig], left_at: None, turned: false });
            from = to;
        }
    }

    fn still_held(&self, held: &Held) -> bool {
        held.left_at.is_none_or(|t| self.clock.minutes < t + held.release)
    }

    /// Does the game still keep some of these pieces locked behind another train? Not asked
    /// for the train's own route (`own`): the game sets it only once that is released.
    fn held_by_others(&self, pieces: &[Piece], own_id: u16, own: &[Piece]) -> bool {
        let others = self.trains.values().filter(|t| t.id != own_id);
        others.flat_map(|t| &t.held).chain(&self.gone).filter(|h| self.still_held(h)).flat_map(|h| h.pieces.iter().chain(h.locks.iter().map(|l| &l.0))).any(|&(seg, lo, hi)| {
            pieces.iter().filter(|p| p.0 == seg).any(|&(_, a, b)| {
                let (from, to) = (lo.max(a), hi.min(b));
                to - from > 0.01 && !own.iter().any(|o| o.0 == seg && o.1 <= from + 0.01 && to <= o.2 + 0.01)
            })
        })
    }

    /// The track of a signal's route, from the signal to its target.
    fn route_pieces(&self, sig: usize, index: usize) -> Vec<Piece> {
        let signal = &self.map.signals[sig];
        let route = &signal.routes[index - 1];
        let last = route.segments.len().saturating_sub(1);
        let mut pieces = Vec::new();
        for (i, &seg) in route.segments.iter().enumerate() {
            let lo = if i == 0 { signal.distance } else { 0.0 };
            let hi = route.target_distance.filter(|_| i == last).unwrap_or(self.router.length(seg));
            if hi > lo {
                pieces.push(self.router.canonical_piece(seg, lo, hi));
            }
        }
        pieces
    }

    // -- when a route may be set (clearance.rs) ------------------------------------------

    /// Route signals whose routes a block from s_from to s_to sets (as set_routes) and
    /// that are not set yet: (route distance, signal).
    fn block_route_signals(&self, train: &Train, s_from: f64, s_to: f64) -> Vec<(f64, usize)> {
        let mut out = Vec::new();
        let mut s = -train.front.1;
        for &seg in &train.route {
            if s > s_to {
                break;
            }
            for &(d, sig) in self.route_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                let sd = s + d;
                let id = &self.map.signals[sig].id;
                let set = train.signal_routes.iter().any(|e| &e.signal == id && (e.odo - train.odo - sd).abs() < 1.0);
                if (s_from - 1.0).max(-0.5) <= sd && sd < s_to - 0.5 && !set {
                    out.push((sd, sig));
                }
            }
            s += self.router.length(seg);
        }
        out
    }

    /// Signals and markers along the train's route between route distances a and b, in
    /// order: (distance, signal, passed in its own direction). Markers count both ways.
    fn signals_along(&self, train: &Train, a: f64, b: f64) -> Vec<(f64, usize, bool)> {
        let mut out = Vec::new();
        let mut s = -train.front.1;
        for &seg in &train.route {
            if s > b {
                break;
            }
            let length = self.router.length(seg);
            for &i in self.map.signals_by_segment.get(&seg).into_iter().flatten() {
                let d = s + self.map.signals[i].distance;
                if a <= d && d <= b {
                    out.push((d, i, true));
                }
            }
            if let Some(back) = self.router.reverse(seg) {
                for &i in self.map.signals_by_segment.get(&back).into_iter().flatten() {
                    let x = &self.map.signals[i];
                    let d = s + length - x.distance;
                    if clearance::is_marker(x.cls.as_deref()) && a <= d && d <= b {
                        out.push((d, i, false));
                    }
                }
            }
            s += length;
        }
        out.sort_by(|x, y| x.0.total_cmp(&y.0));
        out
    }

    /// Route signals between route distances a and b, set or not.
    fn route_signals_between(&self, train: &Train, a: f64, b: f64) -> usize {
        self.signals_along(train, a, b).iter().filter(|x| x.2 && !self.map.signals[x.1].routes.is_empty()).count()
    }

    /// A main signal a route section may end at (_createRouteFromPath: canTerminateRoute).
    fn ends_section(&self, sig: usize) -> bool {
        let s = &self.map.signals[sig];
        s.main && s.terminates_route
    }

    /// Does a route section of the train end at the signal at route distance s? At one for shunting
    /// only where the train shunts to the stop before it, others run past it (`match_route`).
    fn ends_section_of(&self, train: &Train, s: f64, sig: usize) -> bool {
        let shunts_there = || {
            let stop = self.stop_before(train, s).filter(|&(_, at)| self.route_signals_between(train, at + 0.5, s - 0.5) == 0);
            stop.is_some_and(|(key, _)| train.chain[key.trip].on_sight(key.real))
        };
        self.ends_section(sig) && (!self.map.signals[sig].shunting_sign || shunts_there())
    }

    /// The ends of the route sections from route distance s on, at most `n`.
    fn section_ends(&self, train: &Train, s: f64, n: usize) -> Vec<f64> {
        let end = self.route_length(train);
        let mut ends: Vec<f64> =
            self.signals_along(train, s + 0.5, end).into_iter().filter(|x| x.2 && self.ends_section_of(train, x.0, x.1)).map(|x| x.0).take(n).collect();
        if ends.len() < n {
            ends.push(end);
        }
        ends
    }

    /// The last stop the train makes before route distance s, with its route distance (0: it
    /// stands there).
    fn stop_before(&self, train: &Train, s: f64) -> Option<(StopKey, f64)> {
        let stands = train.state == State::Dwell;
        let stop = train.stop_points().iter().enumerate().filter(|(i, p)| p.s < s - 0.5 || (*i == 0 && stands)).last().map(|(_, p)| (p.key, p.s));
        stop.or(train.exit().map(|e| (e.stop, 0.0)))
    }

    /// Minutes until the train reaches route distance s, as the game reckons it
    /// (RouteSection.getETA: 12 m/s, and it leaves the platform sections on the way no earlier
    /// than at their departure). A train standing at the signal, or at a stop with no other
    /// main signal before it, has 0, as there what is left of its section counts.
    fn eta(&self, train: &Train, s: f64) -> f64 {
        let at_signal = s <= SIGNAL_MARGIN + 1.0
            || (train.state == State::Dwell && !self.signals_along(train, 0.0, s - 0.5).iter().any(|x| x.2));
        let minutes = |a: f64, b: f64| if at_signal { 0.0 } else { (b - a) / clearance::ETA_SPEED / 60.0 };
        // a stop it only passes counts as well: its route section has the departure time
        let mut stops: Vec<(f64, f64)> = train.vias.iter().map(|v| (v.1 - train.odo, train.stop_departure(v.0))).filter(|v| v.0 > 0.0 && v.0 < s - 0.5).collect();
        stops.extend(train.exit().map(|e| (0.0, e.departure)));
        let stands = train.state == State::Dwell;
        for (i, p) in train.stop_points().iter().enumerate() {
            if p.s < s - 0.5 || (i == 0 && stands) {
                stops.push((p.s, if i == 0 && stands { train.exit_departure(p.key).unwrap_or(train.depart_at) } else { train.section_departure(p.key) }));
            }
        }
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(first) = stops.first() else { return minutes(0.0, s) };
        let ends: Vec<f64> =
            self.signals_along(train, first.0, s - 0.5).into_iter().filter(|x| x.2 && self.ends_section_of(train, x.0, x.1)).map(|x| x.0).collect();
        let (mut eta, mut from) = (0.0f64, 0.0);
        for (i, &(at, departure)) in stops.iter().enumerate() {
            // the platform's section ends at the next signal behind the stop
            let end = if i + 1 == stops.len() && ends.iter().all(|&e| e <= at) { s } else { ends.iter().copied().find(|&e| e > at).unwrap_or(s) };
            eta = (eta + minutes(from, end)).max(departure - self.clock.minutes);
            from = end;
        }
        eta + minutes(from, s)
    }

    /// The departure from the last stop before route distance s.
    fn departure_before(&self, train: &Train, s: f64) -> Option<f64> {
        // a stop it only passes counts as well: its route section has the departure time
        let passed = train.vias.iter().filter(|v| v.1 - train.odo < s - 0.5 && v.1 > train.odo).map(|v| train.stop_departure(v.0));
        let stop = self.stop_before(train, s).map(|(key, at)| {
            if let Some(exit) = train.exit().filter(|e| e.stop == key) {
                exit.departure
            } else if train.state == State::Dwell && at == 0.0 && key == train.stop_key() {
                train.exit_departure(key).unwrap_or(train.depart_at)
            } else {
                train.section_departure(key)
            }
        });
        passed.chain(stop).reduce(f64::max)
    }

    fn is_free(&self, train: &Train, pieces: &[Piece], occupancy: &Occupancy) -> bool {
        !taken(pieces, occupancy, train.id) && !self.held_by_others(pieces, train.id, &[])
    }

    /// The position at route distance s.
    fn pos_at(&self, train: &Train, s: f64) -> Option<Pos> {
        let mut at = -train.front.1;
        for &seg in &train.route {
            let length = self.router.length(seg);
            if s <= at + length + 1e-6 {
                return Some((seg, (s - at).max(0.0)));
            }
            at += length;
        }
        None
    }

    /// The pieces of a way of `length` metres from `from` over `segments`.
    fn way_pieces(&self, from: Pos, length: f64, segments: &[SegId]) -> Vec<Piece> {
        let mut left = length;
        let mut out = Vec::new();
        for (k, &seg) in segments.iter().enumerate() {
            let lo = if k == 0 { from.1 } else { 0.0 };
            let hi = self.router.length(seg).min(lo + left);
            left -= hi - lo;
            if hi > lo {
                out.push(self.router.canonical_piece(seg, lo, hi));
            }
        }
        out
    }

    fn pieces_between(&self, train: &Train, a: f64, b: f64) -> Vec<Piece> {
        self.pieces_along(train, a, b).into_iter().map(|(s, lo, hi, _)| (s, lo, hi)).collect()
    }

    /// The positions of a signal or marker; a marker both ways.
    fn positions_of(&self, name: &str) -> Vec<Pos> {
        let Some(&i) = self.signal_names.get(name) else { return vec![] };
        let s = &self.map.signals[i];
        let Some(seg) = s.segment else { return vec![] };
        let mut out = vec![(seg, s.distance)];
        if clearance::is_marker(s.cls.as_deref()) || s.routes.is_empty() {
            if let Some(back) = self.router.reverse(seg) {
                out.push((back, self.router.length(seg) - s.distance));
            }
        }
        out
    }

    /// Why the game would not set the routes of the block from s_from to s_to now
    /// (ControlCenter.updateRouteSectionClearance, RouteSection.canSetRoute), or None.
    fn clearance_denied(&mut self, train: &mut Train, s_from: f64, s_to: f64, pieces: &[Piece], occupancy: &Occupancy) -> Option<&'static str> {
        let signals = self.block_route_signals(train, s_from, s_to);
        let &(s_first, _) = signals.first()?;
        let now = self.clock.minutes;
        if self.clearance.sequential && train.signal_routes.iter().any(|e| e.clear_at - ROUTE_SET_MARGIN / 60.0 > now) {
            return Some("previous route not shown yet");
        }
        if self.held_by_others(pieces, train.id, &[]) {
            return Some("track locked");
        }
        for &(s_sig, sig) in &signals {
            if let Some(why) = self.signal_denied(train, s_sig, sig, occupancy) {
                return Some(why);
            }
        }
        if self.precedence_denied(train, s_first, s_to, pieces) {
            return Some("precedence");
        }
        self.too_many_blocks(train, s_from, s_to).then_some("maxBlocksAhead")
    }

    /// SimpleInterlocking.allowsClearance: the block's first route is too many blocks ahead.
    /// Standing at a stop makes no difference.
    fn too_many_blocks(&self, train: &Train, s_from: f64, s_to: f64) -> bool {
        self.clearance.max_blocks_ahead.is_some_and(|max| {
            self.block_route_signals(train, s_from, s_to).first().is_some_and(|&(s, sig)| self.blocks_in_front(train, s, sig) >= max)
        })
    }

    /// Main signals that can end a section between the train and its route's signal at s_sig; those
    /// for shunting only while its trip shunts to the last stop planned (ControlCenterTrip.getCurrentFilter).
    fn blocks_in_front(&self, train: &Train, s_sig: f64, sig: usize) -> usize {
        let shunts = train.stop_points().last().is_some_and(|p| train.chain[p.key.trip].on_sight(p.key.real));
        let counts = |i: usize| i != sig && self.ends_section(i) && (shunts || !self.map.signals[i].shunting_sign);
        self.signals_along(train, 0.0, s_sig - 0.5).iter().filter(|x| x.2 && counts(x.1)).count()
    }

    /// The rules of one signal's route for the train (allowsClearanceForSection,
    /// InterlockingManager.allowsClearance).
    fn signal_denied(&mut self, train: &mut Train, s_sig: f64, sig: usize, occupancy: &Occupancy) -> Option<&'static str> {
        let now = self.clock.minutes;
        let auto_block = self.map.signals[sig].auto_block && self.clearance.sequential; // ignoresClearanceETA
        // the route out of a stop
        let stop = self.stop_before(train, s_sig);
        let out_of_stop = stop.is_some_and(|(_, t)| self.route_signals_between(train, t + 0.5, s_sig - 0.5) == 0);
        // the stop whose platform the train's section before the signal belongs to, also one it passes:
        // only for the route out of it its settings count (RouteSection.setTimetableInfo)
        let platform = self.section_stop(train, s_sig);
        let there = |s: f64| s <= 0.0 && (train.state == State::Dwell || train.exit().is_some() || train.passed_stop.is_some());
        let mut approved = false;
        if let Some((key, s)) = platform.filter(|&(key, _)| train.stop_at(key).departure_approval) {
            // given by the AI once it is at the stop (TrainAIController.updateWaitForDeparture)
            if !there(s) {
                return Some("waitForDepartureApproval");
            }
            approved = train.chain[key.trip].is_service_run && !train.stop_at(key).wait_for_departure;
        }
        if !auto_block {
            let max = platform.and_then(|(key, _)| train.stop_at(key).route_setting_max_eta).unwrap_or(clearance::ROUTE_SETTING_MAX_ETA);
            // approved on a trip without passengers: it needn't wait for the timetable
            let eta = if approved { s_sig.max(0.0) / clearance::ETA_SPEED / 60.0 } else { self.eta(train, s_sig) };
            if eta > max {
                return Some("ETA");
            }
        }
        if let Some((key, seconds)) = platform.and_then(|(key, _)| Some((key, train.stop_at(key).route_setting_wait_timer?))) {
            if train.route_wait.is_none_or(|w| w.0 != key) {
                train.route_wait = self.waits_before(train, s_sig).then_some((key, now));
            }
            if train.route_wait.is_none_or(|w| (now - w.1) * 60.0 < seconds) {
                return Some("routeSettingWaitTimer");
            }
        }
        if self.waits_for_login(train, s_sig) {
            return Some("login");
        }
        let rule = self.rule_for(train, s_sig, sig);
        // the departure signal delay
        if out_of_stop && !auto_block {
            if let Some((lo, hi)) = rule.as_ref().and_then(|r| r.departure_delay).or(self.clearance.departure_delay) {
                let offset = match train.departure_offsets.iter().find(|o| o.0 == sig) {
                    Some(o) => o.1,
                    None => {
                        let x = train.rng.gen_range(lo..=hi) as f64;
                        train.departure_offsets.push((sig, x));
                        x
                    }
                };
                let departure = self.departure_before(train, s_sig).unwrap_or(now);
                if (departure - now) * 60.0 > offset {
                    return Some("departure signal delay");
                }
            }
        }
        if let Some(blocked) = self.direction_block_denied(train, s_sig) {
            return Some(blocked); // also for signals without an interlocking route
        }
        let rule = rule?;
        if let Some(marker) = &rule.clear_until {
            if !self.free_until(train, s_sig, marker, occupancy) {
                return Some("clearUntil");
            }
        }
        for (from, to) in &rule.require_free {
            if !self.section_free(train, from, to, occupancy) {
                return Some("requireFree");
            }
        }
        if let Some(r) = &rule.reservation {
            if self.platform_reserved(train, r) {
                return Some("platformReservation");
            }
        }
        // approach: not for the route out of the stop the train stands at or runs into
        let entered = out_of_stop && stop.is_some_and(|(_, t)| self.route_signals_between(train, 0.0, t) == 0);
        if !entered {
            if s_sig < 0.0 {
                return (-s_sig >= clearance::APPROACH_OVERRUN).then_some("approach");
            }
            if rule.approach_distance.is_some_and(|d| s_sig > d + train.speed * self.clearance.routing_time[sig]) {
                return Some("approachDistance");
            }
            if let Some(blocks) = rule.approach_blocks {
                if self.blocks_in_front(train, s_sig, sig) >= blocks {
                    return Some("approachBlocks");
                }
            }
        }
        None
    }

    /// Track without routes ends at the signal at route distance s_sig, and the train has not reached
    /// the login trigger before it yet (RouteSection.canSetRoute)? One it stops at counts.
    fn waits_for_login(&self, train: &Train, s_sig: f64) -> bool {
        if self.logins.is_empty() || !self.pos_at(train, s_sig).is_some_and(|pos| self.is_independent(pos)) {
            return false;
        }
        let from = (s_sig - LOGIN_RANGE).max(SIGNAL_MARGIN + STOPS_SHORT);
        let mut s = -train.front.1;
        let mut waits = false;
        for &seg in &train.route {
            if s >= s_sig {
                break;
            }
            let inside = |d: f64| from < s + d && s + d < s_sig - 0.01;
            // the last one before the signal, with no other main signal in between
            let last = |places: Option<&Vec<f64>>| places.into_iter().flatten().copied().filter(|&d| inside(d)).reduce(f64::max);
            let (login, main) = (last(self.logins.get(&seg)), last(self.end_signals.get(&seg)));
            if login.is_some() || main.is_some() {
                waits = login > main;
            }
            s += self.router.length(seg);
        }
        waits
    }

    /// The last stop before the signal at route distance s_sig, also one the train passes, if no
    /// route signal is between them: (stop, its route distance, 0 or less where the train is there).
    fn section_stop(&self, train: &Train, s_sig: f64) -> Option<(StopKey, f64)> {
        let passed = train.passed_stop.map(|(key, odo)| (key, odo - train.odo));
        let vias = train.vias.iter().map(|v| (v.0, v.1 - train.odo)).filter(|v| v.1 < s_sig - 0.5);
        let stop = passed.into_iter().chain(vias).chain(self.stop_before(train, s_sig)).max_by(|a, b| a.1.total_cmp(&b.1))?;
        (self.route_signals_between(train, stop.1.max(-0.5) + 0.5, s_sig - 0.5) == 0).then_some(stop)
    }

    /// Does the train stand or creep on the last metres before the signal at route distance s_sig
    /// (RouteSection._updateWaitTimer)?
    fn waits_before(&self, train: &Train, s_sig: f64) -> bool {
        let start = train.signal_routes.iter().map(|e| e.odo - train.odo).filter(|&s| s < s_sig - 0.5).reduce(f64::max);
        let section = start.map_or(f64::INFINITY, |s| s_sig - s);
        train.speed < clearance::WAIT_TIMER_SPEED && s_sig <= (clearance::WAIT_TIMER_SHARE * section).min(clearance::WAIT_TIMER_LENGTH)
    }

    /// The destination of the train on its route from the signal at route distance s, if the
    /// signal's interlocking routes ask for it: that of the stop the route leads to.
    fn destination(&self, train: &Train, s: f64, sig: usize) -> Option<String> {
        if !self.map.signals[sig].name.as_deref().is_some_and(|n| self.clearance.asks_destination(n)) {
            return None;
        }
        let points = train.stop_points();
        let vias = train.vias.iter().map(|v| (v.0, v.1 - train.odo));
        let ahead = vias.chain(points.iter().map(|p| (p.key, p.s))).filter(|x| x.1 > s).min_by(|a, b| a.1.total_cmp(&b.1));
        let key = ahead.map(|x| x.0).or(points.last().map(|p| p.key))?;
        self.data.destination(&train.chain[key.trip..], train.chain[key.trip].real[key.real])
    }

    /// The interlocking route of a signal for the train's path: signals and markers of the
    /// next sections (InterlockingManager._collectSignalsOnPath).
    fn rule_for(&self, train: &Train, s_sig: f64, sig: usize) -> Option<Rule> {
        let name = self.map.signals[sig].name.as_deref()?;
        if !self.clearance.has_rules(name) {
            return None;
        }
        let limit = *self.section_ends(train, s_sig, clearance::MATCH_LOOKAHEAD_SECTIONS).last()?;
        let along = self.signals_along(train, s_sig + 0.01, limit + 0.01);
        let path: Vec<&str> = along.iter().filter_map(|x| self.map.signals[x.1].name.as_deref()).collect();
        self.clearance.rule(name, &train.recent_signals, &path, self.destination(train, s_sig, sig).as_deref()).cloned()
    }

    /// InterlockingManager._isPathFreeUntil: the train's path up to the marker, or the way
    /// from the end of one of its next sections to it, free.
    fn free_until(&self, train: &Train, s_sig: f64, marker: &str, occupancy: &Occupancy) -> bool {
        let ends = self.section_ends(train, s_sig, clearance::MATCH_LOOKAHEAD_SECTIONS);
        let limit = *ends.last().unwrap();
        let on_path = self.signals_along(train, s_sig + 0.01, limit).into_iter().find(|x| self.map.signals[x.1].name.as_deref() == Some(marker));
        if let Some((s_m, _, _)) = on_path {
            return self.is_free(train, &self.pieces_between(train, s_sig, s_m), occupancy);
        }
        let targets = self.positions_of(marker);
        for &end in &ends {
            let Some(pos) = self.pos_at(train, end) else { continue };
            for &target in &targets {
                if let Some((length, segments)) = self.switches.way(pos, target, clearance::CLEAR_UNTIL_HOPS) {
                    if length <= clearance::CLEAR_UNTIL_EXTENSION {
                        let mut pieces = self.pieces_between(train, s_sig, end);
                        pieces.extend(self.way_pieces(pos, length, &segments));
                        return self.is_free(train, &pieces, occupancy);
                    }
                }
            }
        }
        true
    }

    /// requireFree: the track between two markers free (the shortest way, either order).
    fn section_free(&self, train: &Train, from: &str, to: &str, occupancy: &Occupancy) -> bool {
        let (a, b) = (self.positions_of(from), self.positions_of(to));
        let mut best: Option<(f64, Pos, Arc<Vec<SegId>>)> = None;
        for (x, y) in a.iter().flat_map(|&x| b.iter().map(move |&y| (x, y))).flat_map(|(x, y)| [(x, y), (y, x)]) {
            if let Some((length, segments)) = self.router.path(x, y) {
                if segments.len() <= clearance::CLEAR_UNTIL_HOPS && best.as_ref().is_none_or(|b| length < b.0) {
                    best = Some((length, x, segments));
                }
            }
        }
        match best {
            Some((length, from, segments)) => self.is_free(train, &self.way_pieces(from, length, &segments), occupancy),
            None => true, // the game warns and does not check it
        }
    }

    /// The upcoming stops of a train: (stop key, arrival minute), at most n.
    fn upcoming_stops(train: &Train, n: usize) -> Vec<(StopKey, f64)> {
        let mut out = Vec::new();
        let mut key = train.stop_key();
        while out.len() < n && key.trip < train.chain.len() {
            if key.real >= train.chain[key.trip].real.len() {
                key = StopKey { trip: key.trip + 1, real: 0 };
                continue;
            }
            out.push((key, train.stop_arrival(key)));
            key.real += 1;
        }
        out
    }

    fn is_reserved_stop(train: &Train, key: StopKey, r: &clearance::Reservation) -> bool {
        let stop = train.stop_at(key);
        let platform = match &train.leg {
            Some(leg) if leg.stop == key => Some(leg.platform.clone()),
            _ => stop.platform.clone(),
        };
        (stop.station == r.station || stop.track_station == r.station) && platform.as_deref() == Some(r.platform.as_str())
    }

    /// Does another train stand or run over a platform's stop point, whatever its trip?
    fn aim_occupied(&self, own_id: u16, r: &clearance::Reservation) -> bool {
        let platform = self.map.stations.get(&r.station).and_then(|s| s.platform(&r.platform));
        let aims: Vec<Piece> = (1..=2)
            .filter_map(|direction| platform?.stop_point(direction, None))
            .map(|(seg, d)| self.router.canonical_piece(seg, (d - 1.0).max(0.0), d))
            .collect();
        self.trains.values().filter(|o| o.id != own_id && o.state != State::Done).any(|o| {
            self.router.tail_of(o.front, &o.trail, o.length).into_iter().any(|(s, lo, hi)| {
                let (seg, lo, hi) = self.router.canonical_piece(s, lo, hi);
                aims.iter().any(|a| a.0 == seg && lo < a.2 - 0.01 && a.1 < hi - 0.01)
            })
        })
    }

    /// InterlockingManager._isPlatformReserved.
    fn platform_reserved(&self, train: &Train, r: &clearance::Reservation) -> bool {
        if self.aim_occupied(train.id, r) {
            return true;
        }
        let now = self.clock.minutes;
        let own = Self::upcoming_stops(train, 10).into_iter().find(|&(k, _)| Self::is_reserved_stop(train, k, r)).map(|x| x.1);
        let tail_seg = self.router.tail_of(train.front, &train.trail, train.length).last().map(|p| p.0);
        for o in self.trains.values().filter(|o| o.id != train.id && o.state != State::Done) {
            let at_stop = Self::is_reserved_stop(o, o.stop_key(), r);
            if at_stop && o.state == State::Dwell {
                return true;
            }
            if at_stop && o.target.is_some_and(|t| self.route_signals_between(o, 0.0, t) == 0) {
                return true; // in the platform's route section
            }
            let behind = tail_seg.is_some_and(|seg| o.route.contains(&seg));
            if behind {
                continue;
            }
            for (key, time) in Self::upcoming_stops(o, 20) {
                if time - now > r.lookahead {
                    break;
                }
                if Self::is_reserved_stop(o, key, r) && own.is_none_or(|t| time <= t) {
                    return true;
                }
            }
        }
        false
    }

    /// The direction block markers along a train's route between a and b: (block, marker, own direction).
    fn block_markers(&self, train: &Train, a: f64, b: f64) -> Vec<(usize, usize, bool)> {
        let block_of = |i: usize| {
            let name = self.map.signals[i].name.as_deref();
            self.clearance.blocks.iter().position(|block| block.iter().any(|m| Some(m.as_str()) == name))
        };
        self.signals_along(train, a, b).into_iter().filter_map(|x| Some((block_of(x.1)?, x.1, x.2))).collect()
    }

    /// InterlockingManager._allowsDirectionBlocks: no other train holds a block this route
    /// enters while it runs through the block the other way.
    fn direction_block_denied(&self, train: &Train, s_sig: f64) -> Option<&'static str> {
        if self.clearance.blocks.is_empty() {
            return None;
        }
        let end = self.section_ends(train, s_sig, 1)[0];
        let entered = self.block_markers(train, s_sig, end);
        if entered.is_empty() {
            return None;
        }
        let own = self.block_markers(train, 0.0, self.route_length(train));
        for o in self.trains.values().filter(|o| o.id != train.id && o.state != State::Done) {
            let held = self.block_markers(o, 0.0, o.eoa - o.odo);
            let contested = |block: usize| entered.iter().any(|e| e.0 == block) && held.iter().any(|h| h.0 == block);
            if held.is_empty() {
                continue;
            }
            let theirs = self.block_markers(o, 0.0, self.route_length(o));
            if own.iter().any(|&(block, m, dir)| contested(block) && theirs.iter().any(|&(_, n, d)| n == m && d != dir)) {
                return Some("directionBlock");
            }
        }
        None
    }

    /// ControlCenter.hasPrecedenceOverConflicts for sections still waiting: another train
    /// whose waiting route runs over this block and that comes there sooner goes first.
    /// One whose next block is in the way of this train cannot, so it does not count; where
    /// the next blocks are in each other's way, the ones after them decide (passing spots).
    fn precedence_denied(&self, train: &Train, s_sig: f64, s_to: f64, pieces: &[Piece]) -> bool {
        let own_track = pieces;
        let overlaps = |a: &[Piece], b: &[Piece]| a.iter().any(|p| b.iter().any(|q| p.0 == q.0 && p.1 < q.2 - 0.01 && q.1 < p.2 - 0.01));
        let mine = self.eta(train, s_sig);
        let held_now = self.train_pieces(train);
        // the block's track and what else it locks (crossings, flanks)
        let mut pieces = pieces.to_vec();
        pieces.extend(self.block_locks(train, s_sig, s_to).into_iter().map(|l| l.0 .0));
        let pieces = &pieces[..];
        let own_points = train.stop_points();
        let own_stop = own_points.iter().find(|p| s_sig < p.s && p.s <= s_to + 0.5);
        for o in self.trains.values().filter(|o| o.id != train.id && o.state != State::Done) {
            let s0 = (o.eoa - o.odo).max(0.0);
            let end = self.route_length(o);
            if end <= s0 + 0.5 {
                continue;
            }
            // where its waiting route first runs over this block
            let mut s = -o.front.1;
            let mut s_conflict = None;
            let mut path: Vec<(SegId, f64)> = Vec::new();
            for &seg in &o.route {
                let length = self.router.length(seg);
                let (a, b) = (s0.max(s), end.min(s + length));
                if b > a + 1e-6 {
                    if overlaps(&[self.router.canonical_piece(seg, a - s, b - s)], pieces) {
                        s_conflict = Some(a);
                        break;
                    }
                    path.push((seg, a));
                }
                s += length;
                if s >= end {
                    break;
                }
            }
            // or where it locks a crossing or flank of this block's track
            let segs: Vec<SegId> = path.iter().map(|p| p.0).collect();
            for ((piece, _), i) in self.path_locks(&segs) {
                if s_conflict.is_none_or(|c| path[i].1 < c) && overlaps(&[piece], own_track) {
                    s_conflict = Some(path[i].1);
                }
            }
            let Some(s_c) = s_conflict else { continue };
            let (next_end, _) = self.next_boundary(o, s0);
            let their_next = self.pieces_between(o, s0, next_end);
            if overlaps(&their_next, &held_now) {
                continue;
            }
            // both next blocks in each other's way: the blocks after them decide who can pass
            // whom (a train that would then run into the other has no precedence)
            if overlaps(&their_next, own_track) {
                let (own_end2, _) = self.next_boundary(train, s_to);
                let (their_end2, _) = self.next_boundary(o, next_end);
                if own_end2 > s_to + 0.5 && their_end2 > next_end + 0.5 {
                    if overlaps(&self.pieces_between(train, s_to, own_end2), &self.train_pieces(o)) {
                        return true;
                    }
                    if overlaps(&self.pieces_between(o, next_end, their_end2), &held_now) {
                        continue;
                    }
                }
            }
            let src = self.block_route_signals(o, s0, s_c + 0.5).last().map_or(s0, |x| x.0.max(s0));
            let theirs = self.eta(o, src);
            // both run into the same platform: the one leaving first
            let their_points = o.stop_points();
            let their_stop = their_points.iter().find(|p| p.s > src).filter(|p| p.s <= self.next_boundary(o, src).0 + 0.5);
            if let (Some(own), Some(their)) = (own_stop, their_stop) {
                let (a, b) = (train.stop_at(own.key), o.stop_at(their.key));
                if a.track_station == b.track_station && own.platform == their.platform && a.alt_platforms.is_empty() && b.alt_platforms.is_empty() {
                    let etd = |x: &Train, from: f64, p: &StopPoint| {
                        let arrive = self.eta(x, from) + (p.s - from) / clearance::ETA_SPEED / 60.0;
                        arrive.max(x.section_departure(p.key) - self.clock.minutes)
                    };
                    if etd(o, src, their) < etd(train, s_sig, own) {
                        return true;
                    }
                    continue;
                }
            }
            if theirs < mine {
                return true;
            }
        }
        false
    }

    // -- signals -------------------------------------------------------------------------

    /// 1-based index of the signal's route that fits the path `tail` (segments from the
    /// signal's segment on), or None; and whether the path ends before the route does.
    /// Shunting routes end at a signal that counts for shunting trains only (MainSignal.
    /// isRelevantForFilter), such as Hamburg's stop sign for trains that turn. Other trains run
    /// past it on the route to the next main signal, which clears the sign for them; as the
    /// target of their route it would stay at stop (RoutePathfinding, RouteSection.onRouteSet).
    /// `shunts_to`: metres to the stop of a train that is shunting; the route may end at such a
    /// signal behind it.
    fn match_route(&self, sig: usize, tail: &[SegId], shunts_to: Option<f64>) -> Option<(usize, bool)> {
        let ends_there = |i: usize| shunts_to.is_some_and(|stop| stop <= self.length_of_route(sig, i + 1) + 0.5);
        self.best_route(sig, tail, |i, r| r.shunting && tail.starts_with(&r.segments) && ends_there(i))
            .or_else(|| self.best_route(sig, tail, |_, r| !r.shunting))
            .or_else(|| self.best_route(sig, tail, |_, _| true))
    }

    /// Metres from a signal to where its route (1-based) ends.
    fn length_of_route(&self, sig: usize, index: usize) -> f64 {
        self.route_pieces(sig, index).iter().map(|p| p.2 - p.1).sum()
    }

    /// Metres from route distance s to the stop the train goes to from there, if its routes to
    /// that stop are for shunting (ControlCenterTrip.getCurrentFilter).
    fn shunts_to(train: &Train, s: f64) -> Option<f64> {
        let points = train.stop_points();
        let stop = points.iter().find(|p| p.s > s)?;
        train.chain[stop.key.trip].on_sight(stop.key.real).then_some(stop.s - s)
    }

    /// The route of a signal among those that `fits` allows that covers most of the path.
    fn best_route(&self, sig: usize, tail: &[SegId], fits: impl Fn(usize, &Route) -> bool) -> Option<(usize, bool)> {
        let mut best: Option<(usize, (usize, f64, isize), bool)> = None;
        for (i, route) in self.map.signals[sig].routes.iter().enumerate() {
            let segs = &route.segments;
            let n = segs.len().min(tail.len());
            if n == 0 || segs[..n] != tail[..n] || !fits(i, route) {
                continue;
            }
            let key = (n, -route.priority, -(i as isize));
            let better = match &best {
                None => true,
                Some((_, bk, _)) => {
                    (key.0, key.1, key.2).partial_cmp(&(bk.0, bk.1, bk.2)) == Some(std::cmp::Ordering::Greater)
                }
            };
            if better {
                best = Some((i + 1, key, n < segs.len()));
            }
        }
        best.map(|(i, _, partial)| (i, partial))
    }

    /// km/h: speedLimit of the stop the route of the signal at route distance s leads to, None
    /// for none. The game sets it on every route section of a trip towards that stop; the last
    /// one, at the platform, takes the next stop's if its own stop has none
    /// (ControlCenterTrip._createRouteSectionsTo).
    fn timetable_limit(&self, train: &Train, s: f64) -> Option<f64> {
        let points = train.stop_points();
        let stop = points.iter().find(|p| p.s > s).or(points.last())?;
        let mut limit = train.stop_at(stop.key).speed_limit;
        if limit.is_none() && self.route_signals_between(train, s + 0.5, stop.s - 0.5) == 0 {
            limit = Self::key_after(train, stop.key).and_then(|key| train.stop_at(key).speed_limit);
        }
        limit.filter(|v| *v > 0.0 && *v < 999.0)
    }

    /// Is the route of the signal at route distance s on sight because of the stop it leads to
    /// (Timetable::on_sight)? A signal of an interlocking has its aspect from
    /// there (one for on sight, where the map wants that); one without an aspect for it would
    /// hold the train for good.
    fn on_sight(&self, train: &Train, s: f64, sig: usize) -> bool {
        if self.signal_speeds.in_interlocking(&self.map.signals[sig]) || SignalSpeeds::on_sight_limit(&self.map.signals[sig]).is_none() {
            return false;
        }
        let points = train.stop_points();
        train.on_sight_now
            || points.iter().find(|p| p.s > s).or(points.last()).is_some_and(|stop| train.chain[stop.key.trip].on_sight(stop.key.real))
    }

    /// The stop a train makes after another one, also of its next trip.
    fn key_after(train: &Train, key: StopKey) -> Option<StopKey> {
        let trip = &train.chain[key.trip];
        if let Some(real) = (key.real + 1..trip.real.len()).find(|&i| !trip.passes(i)) {
            return Some(StopKey { trip: key.trip, real });
        }
        train.chain.get(key.trip + 1).filter(|t| !t.real.is_empty()).map(|_| StopKey { trip: key.trip + 1, real: 0 })
    }

    /// When the clients show a new route of this train: the game sets a train's routes one
    /// after the other where an interlocking runs (ControlCenter.getSetsRoutesSequentially;
    /// RouteSection.canSetNextSection waits for the previous route's onRouteSet), each
    /// taking the routing time. So a route counts from the train's previous one at the
    /// earliest; several routes given at once become visible one by one.
    fn chained_clear_at(&self, train: &Train) -> f64 {
        let now = self.clock.minutes;
        let previous = train.signal_routes.iter().map(|e| e.clear_at).fold(now, f64::max);
        previous + self.route_set_time / 60.0
    }

    /// When the clients show a route set now: where routes are set one after the other, after
    /// the route setting delay (0-1.5 s) and the signal's routing time; else as before.
    fn shown_at(&mut self, train: &mut Train, sig: usize) -> f64 {
        if !self.clearance.sequential {
            return self.chained_clear_at(train);
        }
        let now = self.clock.minutes;
        let previous = train.signal_routes.iter().map(|e| e.clear_at).fold(now, f64::max);
        let delay = train.rng.gen_range(0.0..clearance::ROUTE_SETTING_DELAY_MAX);
        now.max(previous - ROUTE_SET_MARGIN / 60.0) + (delay + self.clearance.routing_time[sig] + ROUTE_SET_MARGIN) / 60.0
    }

    /// Routes for the main signals the train may now pass: from the old end of authority
    /// (a signal there is passed now) to before the new one.
    fn set_routes(&mut self, train: &mut Train, s_from: f64, s_to: f64) {
        self.physical_occupancy(train);
        let mut s = -train.front.1;
        let route = train.route.clone();
        for (i, &seg) in route.iter().enumerate() {
            if s > s_to {
                break;
            }
            let sigs = self.route_signals.get(&seg).cloned().unwrap_or_default();
            for (d, sig) in sigs {
                let sd = s + d;
                if !((s_from - 1.0).max(-0.5) <= sd && sd < s_to - 0.5) {
                    continue;
                }
                let odo = train.odo + sd;
                let sig_id = self.map.signals[sig].id.clone();
                if train.signal_routes.iter().any(|e| e.signal == sig_id && (e.odo - odo).abs() < 1.0) {
                    continue;
                }
                let Some((index, partial)) = self.match_route(sig, &route[i..], Self::shunts_to(train, sd)) else {
                    self.stats.routes_unmatched += 1;
                    continue;
                };
                self.switches.set_path(&self.map.signals[sig].routes[index - 1].segments);
                self.hold_route(train, sig, index, odo);
                let mut entry = RouteEntry {
                    signal: sig_id,
                    route: index,
                    target: self.map.signals[sig].routes[index - 1].target.clone().unwrap_or_default(),
                    odo,
                    segment: seg,
                    clear_at: self.shown_at(train, sig),
                    tt: self.timetable_limit(train, sd),
                    on_sight: self.on_sight(train, sd, sig),
                    allow_occupied: train.on_sight_now,
                    shown: None,
                    speed: None,
                    ai_speed: None,
                    self_block: None,
                    aspect: self.choose_aspect(train, sig, index, odo, s_to, &train.recent_signals),
                    came_from: train.recent_signals.clone(),
                    choose_at: self.choose_at(sig),
                };
                let path = self.path_signals(train, i, d, s_to);
                self.route_speed(&mut entry, sig, &path);
                if entry.speed.is_some() {
                    self.stats.signal_limits += 1;
                }
                self.stats.routes_set += 1;
                if partial {
                    self.stats.routes_partial += 1;
                }
                self.notify_route_set(train, &entry);
                train.departure_offsets.retain(|o| o.0 != sig);
                train.recent_signals.push(self.map.signals[sig].name.clone().unwrap_or_default());
                if train.recent_signals.len() > FROM_LOOKBACK {
                    train.recent_signals.remove(0);
                }
                train.signal_routes.push(entry);
            }
            s += self.router.length(seg);
        }
    }

    /// The interlocking route a signal at `odo` takes its aspect from, with the train's
    /// authority ending s_end metres ahead of its front. Free is as in InterlockingManager.
    /// _isPartFree: no train there (`physical`) and no route locked. The authority of a train
    /// that has no route yet (it appeared at a platform) is neither.
    #[allow(clippy::too_many_arguments)]
    fn choose_aspect(&self, train: &Train, sig: usize, index: usize, odo: f64, s_end: f64, came_from: &[String]) -> Option<Choice> {
        let physical = self.physical.as_ref().expect("physical_occupancy before");
        let authority = train.odo + s_end - odo;
        let own = self.route_pieces(sig, index);
        let destination = self.destination(train, odo - train.odo, sig);
        self.signal_speeds.choose(&self.router, &self.switches, &self.map.signals[sig], came_from, destination.as_deref(), authority, &|pieces| {
            !taken(pieces, physical, train.id) && !self.held_by_others(pieces, train.id, &own)
        })
    }

    /// The game's signal takes its aspect when it shows, the routing time after its route was
    /// locked (RouteSection.onRouteSet), not when the route is set: what is still locked behind
    /// the train ahead then may be free by now. The clients show it the routing time after the
    /// route's message. None: chosen for good at once (no routing time).
    fn choose_at(&self, sig: usize) -> Option<f64> {
        let wait = self.clearance.routing_time[sig] - CHOOSE_BEFORE;
        (self.clearance.sequential && wait > 0.0).then(|| self.clock.minutes + wait / 60.0)
    }

    /// Signals about to show choose their aspect for good.
    fn settle_aspects(&mut self, train: &mut Train, now: f64) {
        if !train.signal_routes.iter().any(|e| e.choose_at.is_some_and(|t| t <= now)) {
            return;
        }
        self.physical_occupancy(train);
        let map = self.map.clone();
        let s_end = train.eoa - train.odo;
        let mut routes = std::mem::take(&mut train.signal_routes);
        for e in routes.iter_mut().filter(|e| e.choose_at.is_some_and(|t| t <= now)) {
            e.choose_at = None;
            let Some(&sig) = map.signal_index.get(&e.signal) else { continue };
            let Some(i) = train.route.iter().position(|&seg| seg == e.segment).filter(|_| e.odo > train.odo - 0.5) else { continue };
            let aspect = self.choose_aspect(train, sig, e.route, e.odo, s_end, &e.came_from);
            if aspect != e.aspect {
                e.aspect = aspect;
                let path = self.path_signals(train, i, map.signals[sig].distance, s_end);
                self.route_speed(e, sig, &path);
                self.stats.aspects_settled += 1;
                self.notify_route_set(train, e);
            }
        }
        train.signal_routes = routes;
    }

    /// New routes behind the first `known`: signals of interlockings with aspectUpgrade
    /// (Uhlandstrasse) up to three routes before them choose again and may show more.
    fn upgrade_aspects(&mut self, train: &mut Train, known: usize, s_end: f64) {
        self.physical_occupancy(train);
        let map = self.map.clone();
        let mut routes = std::mem::take(&mut train.signal_routes);
        let first = known.saturating_sub(MATCH_LOOKAHEAD_SECTIONS - 1);
        for e in &mut routes[first..known] {
            if e.odo <= train.odo || !e.aspect.as_ref().is_some_and(|c| c.upgrade) {
                continue;
            }
            let Some(&sig) = map.signal_index.get(&e.signal) else { continue };
            let Some(i) = train.route.iter().position(|&seg| seg == e.segment) else { continue };
            let aspect = self.choose_aspect(train, sig, e.route, e.odo, s_end, &e.came_from);
            if aspect == e.aspect {
                continue;
            }
            let mut new = RouteEntry { aspect, ..e.clone() };
            let path = self.path_signals(train, i, map.signals[sig].distance, s_end);
            self.route_speed(&mut new, sig, &path);
            // never less than shown before: the train may be too close to brake for it
            if new.speed.unwrap_or(f64::INFINITY) >= e.speed.unwrap_or(f64::INFINITY) {
                *e = new;
                self.notify_route_set(train, e);
            }
        }
        train.signal_routes = routes;
    }

    /// The signal's speed for the entry's route; a self-block signal that shows another
    /// speed with one free block keeps both (see follow_self_block).
    fn route_speed(&mut self, entry: &mut RouteEntry, sig: usize, path: &[usize]) {
        let map = self.map.clone();
        let aspect = entry.aspect.as_ref().and_then(|c| c.aspect.as_deref());
        let (mut speed, mut one) = self.signal_speeds.speeds(&map.signals[sig], entry.route, path, aspect, entry.on_sight);
        if let Some(tt) = entry.tt {
            // the stop's timetable speed limit (RouteSection.getTimetableSpeedLimit): the
            // signal shows at most that much (MainSignal.getSpeedLimit)
            speed = Some(speed.map_or(tt, |v| v.min(tt)));
            one = Some(one.map_or(tt, |v| v.min(tt)));
        }
        entry.speed = speed;
        entry.self_block = if one != speed { Some((speed, one)) } else { None };
        // a self-block signal goes with the free blocks each game sees, one at stop has no speed
        let signal = &map.signals[sig];
        let from_interlocking = aspect.is_some_and(|a| signal.route_speeds.as_ref().is_some_and(|p| p.interlocking_limit(a).is_some()));
        entry.shown = if signal.auto_block && !from_interlocking {
            None
        } else {
            let section = self.signal_speeds.signals_on_route(sig, entry.route);
            let shown = self.signal_speeds.shown_aspect(signal, entry.route, &section, aspect, entry.on_sight);
            shown.filter(|a| !signal.is_stop_aspect(a)).map(str::to_string)
        };
        let aspect = entry.shown.as_deref().or(aspect);
        entry.ai_speed = signal.aspects_ai.iter().find(|a| Some(a.0.as_str()) == aspect).map(|a| a.1);
    }

    /// Where the trains physically are (no reservations), with `extra` (the train being
    /// updated, out of the map meanwhile).
    fn physical_occupancy(&mut self, extra: &Train) -> &Occupancy {
        if self.physical.is_none() {
            let mut occ: Occupancy = HashMap::new();
            for train in self.trains.values().chain(std::iter::once(extra)) {
                for (s, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length) {
                    let (seg, lo, hi) = self.router.canonical_piece(s, lo, hi);
                    occ.entry(seg).or_default().push((lo, hi, train.id));
                }
            }
            self.physical = Some(occ);
        }
        self.physical.as_ref().unwrap()
    }

    /// Self-block signals ahead show their speed for the free blocks now
    /// (MainSignal.updateAutoBlockAspect, until the train has entered the route).
    fn follow_self_block(&mut self, train: &mut Train, occupancy: &Occupancy) {
        if !train.signal_routes.iter().any(|e| e.self_block.is_some() && e.odo > train.odo) {
            return;
        }
        let map = self.map.clone();
        self.physical_occupancy(train);
        let physical = self.physical.take().unwrap();
        for e in train.signal_routes.iter_mut() {
            let Some((free, one)) = e.self_block else { continue };
            if e.odo <= train.odo {
                continue;
            }
            let Some(sig) = map.signal(&e.signal) else { continue };
            let blocks = self.self_block.free_blocks(&self.router, sig, train.id, occupancy, &physical);
            let speed = if blocks == 1 { one } else { free };
            if blocks == 1 && e.speed != speed {
                self.stats.one_block_aspects += 1;
            }
            e.speed = speed;
        }
        self.physical = Some(physical);
    }

    /// Signals on the train's path after the one at distance d of train.route[i], up to
    /// MATCH_LOOKAHEAD_SECTIONS main signals (the interlocking's look-ahead) and no further
    /// than the train's authority (s_end from its front): the clients' interlocking only
    /// knows the routes given so far, and picks the aspect from those.
    fn path_signals(&self, train: &Train, i: usize, d: f64, s_end: f64) -> Vec<usize> {
        let mut result = Vec::new();
        let mut mains = 0;
        let mut s = train.route[..i].iter().map(|&seg| self.router.length(seg)).sum::<f64>() - train.front.1;
        for k in i..train.route.len() {
            for &sig in self.map.signals_by_segment.get(&train.route[k]).map(|v| v.as_slice()).unwrap_or(&[]) {
                if k == i && self.map.signals[sig].distance <= d + 1e-6 {
                    continue;
                }
                if s + self.map.signals[sig].distance > s_end + 1.0 {
                    return result;
                }
                result.push(sig);
                if !self.map.signals[sig].routes.is_empty() {
                    mains += 1;
                    if mains >= MATCH_LOOKAHEAD_SECTIONS {
                        return result;
                    }
                }
            }
            s += self.router.length(train.route[k]);
        }
        result
    }

    /// Cancel the routes ahead of the front, except those keep(entry) accepts.
    fn cancel_routes(&mut self, train: &mut Train, keep: &mut dyn FnMut(&Train, &RouteEntry) -> bool) {
        let routes = std::mem::take(&mut train.signal_routes);
        let mut still = Vec::new();
        for e in routes {
            if e.odo > train.odo && !keep(train, &e) {
                self.stats.routes_cancelled += 1;
                train.held.retain(|h| (h.signal_odo - e.odo).abs() > 0.5);
                self.notify_route_cancel(train, &e);
            } else {
                still.push(e);
            }
        }
        train.signal_routes = still;
    }

    fn cancel_all_routes(&mut self, train: &mut Train) {
        self.cancel_routes(train, &mut |_, _| false);
    }

    // -- speed ---------------------------------------------------------------------------

    /// Lowest SpeedLimit channel value under the whole train (the game's TrackElement
    /// limit, SpeedProfile.getMinSpeedLimit over the train); none where the track has none.
    /// Behind a sign that ends every other limit only the part of the train past it counts
    /// (TrainComposition._getRangeAfterSupersedingSign).
    pub fn track_limit(&self, train: &Train) -> f64 {
        let mut lowest: Option<f64> = None;
        let mut past = train.limits_from.map_or(f64::INFINITY, |odo| train.odo - odo);
        for (seg, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length) {
            if past <= 0.0 {
                break;
            }
            let (lo, length) = (lo.max(hi - past), hi - lo);
            past -= length;
            let Some(ch) = self.map.segments.get(&seg).and_then(|s| s.channels.get("SpeedLimit")) else { continue };
            let mut consider = |v: Option<f64>| {
                if let Some(v) = v.filter(|v| *v > 0.0) {
                    lowest = Some(lowest.map_or(v, |l| l.min(v)));
                }
            };
            consider(ch.at(lo));
            for (dd, v) in ch.distances.iter().zip(&ch.values) {
                if lo < *dd && *dd <= hi {
                    consider(*v);
                }
            }
        }
        lowest.map(|l| l * KMH).unwrap_or(f64::INFINITY)
    }

    /// The limit the train is under now (for checks): vmax, track, sign and signal.
    pub fn current_limit(&self, train: &Train) -> f64 {
        let signs = [train.sign_limit, train.temp_limit, train.signal_limit];
        signs.into_iter().flatten().fold(train.vmax.min(self.track_limit(train)), f64::min)
    }

    /// On track without routes: where the train stops for a switch that is set wrong for it, or
    /// for its way back (route distance), and the track on both sides of it
    /// (TrainAIController._driveToLocation).
    fn wrong_switch(&self, train: &Train, horizon: f64) -> Option<(f64, [SegId; 2])> {
        if self.independent.is_empty() || self.map.segments.get(&train.front.0)?.operation_mode(train.front.1).is_none_or(|m| m == 0.0 || m == 1.0) {
            return None;
        }
        let target = train.target.unwrap_or(0.0);
        let mut s = -train.front.1;
        for w in train.route.windows(2) {
            let length = self.router.length(w[0]);
            if s > horizon || s + length > target {
                return None;
            }
            if self.independent.contains(&w[0]) {
                let before = if self.switches.next(w[0]) != Some(w[1]) {
                    Some(SWITCH_BEFORE)
                } else {
                    let back = (self.router.reverse(w[1]), self.router.reverse(w[0]));
                    matches!(back, (Some(from), Some(to)) if self.switches.next(from) != Some(to)).then_some(SWITCH_BEFORE_TRAILING)
                };
                if let Some(before) = before {
                    let at = s + (length - before).max(0.1) - STOPS_SHORT;
                    return Some((at, [w[0], w[1]]));
                }
            }
            s += length;
        }
        None
    }

    /// The train stands before a switch that is set wrong: it sets it after a moment, and goes
    /// on a little later.
    fn set_switch(&mut self, train: &mut Train, now: f64) {
        // the switch's track may begin a little further on (STOPS_SHORT)
        let Some((_, pair)) = self.wrong_switch(train, 1.0).filter(|&(at, _)| at <= 0.05 && train.speed < 0.05) else {
            train.switch_at = None;
            return;
        };
        if now >= *train.switch_at.get_or_insert(now + SWITCH_SET / 60.0) {
            self.switches.set_path(&pair);
            train.switch_at = None;
            train.switch_until = now + SWITCH_WAIT / 60.0;
        }
    }

    /// Speed the train may have at the end of a step of dt seconds, from limits here and braking
    /// curves ahead, and the distance to the next stop.
    fn allowed_speed(&self, train: &Train, dt: f64) -> (f64, f64) {
        let here = self.current_limit(train);
        let mut allowed = here;
        let horizon = train.speed * train.speed / (2.0 * BRAKE) + 150.0;
        let mut constraints: Vec<(f64, f64)> = Vec::new();
        // stop point / end of authority / end of route
        if let Some(t) = train.target {
            constraints.push((t, 0.0));
        }
        // only signals before the stop point are braked for with a margin
        let margin = |rel: f64| if train.target.is_some_and(|t| t <= rel) { 0.0 } else { SIGNAL_MARGIN };
        let s_eoa = train.eoa - train.odo;
        let s_eoa = s_eoa - if train.eoa_is_signal { margin(s_eoa) } else { 0.0 };
        constraints.push((s_eoa, 0.0));
        if let Some((at, _)) = self.wrong_switch(train, horizon) {
            constraints.push((at, 0.0));
        }
        if self.clock.minutes < train.switch_until {
            constraints.push((0.0, 0.0));
        }
        for &(key, odo) in &train.vias {
            if odo - train.odo > PASS_REACHED {
                constraints.push((odo - train.odo, train.stop_at(key).pass_by_speed * KMH));
            }
        }
        // lower limits ahead (line speed changes, speed limit signs)
        let mut s = -train.front.1;
        for &seg in &train.route {
            let length = self.router.length(seg);
            if s > horizon {
                break;
            }
            if let Some(ch) = self.map.segments.get(&seg).and_then(|x| x.channels.get("SpeedLimit")) {
                if s > 0.0 {
                    if let Some(st) = ch.start.filter(|v| *v > 0.0) {
                        constraints.push((s - LIMIT_AHEAD, st * KMH)); // the next segment starts lower
                    }
                }
                for (d, v) in ch.distances.iter().zip(&ch.values) {
                    if let Some(v) = v.filter(|v| *v > 0.0) {
                        if s + d > 0.0 {
                            constraints.push((s + d - LIMIT_AHEAD, v * KMH));
                        }
                    }
                }
            }
            for sign in self.sign_limits.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                if sign.limit < 999.0 && s + sign.distance > 0.0 {
                    constraints.push((s + sign.distance - LIMIT_AHEAD, sign.limit * KMH));
                }
            }
            s += length;
        }
        // main signals ahead with a route speed; stop before one that does not show it yet
        let now = self.clock.minutes;
        for e in &train.signal_routes {
            let rel = e.odo - train.odo;
            if e.clear_at > now && -1.0 < rel && rel <= horizon {
                constraints.push((rel - margin(rel), 0.0));
            }
            if let Some(v) = e.speed.into_iter().chain(e.ai_speed).reduce(f64::min) {
                if 0.0 < rel && rel <= horizon {
                    constraints.push((rel - margin(rel), v * KMH));
                }
            }
        }
        // the front is past the sign, the first bogie not yet
        constraints.extend(train.pending_limits.iter().filter(|c| c.part == TrainPart::FirstBogie).filter_map(|c| Some((0.0, c.limit?))));
        // on the curve where the step ends, not where it starts: otherwise it would brake a step too
        // late (v² = v0² + 2 a (dist - way), way = (speed + v) / 2 dt; the game: _driveRaw)
        let half = BRAKE * dt / 2.0;
        for &(dist, v) in &constraints {
            let rest = dist.max(0.0) - train.speed * dt / 2.0;
            let curve = (half * half + v * v + 2.0 * BRAKE * rest).max(0.0).sqrt() - half;
            allowed = allowed.min(if dist > 0.0 { curve.max(v) } else { v });
        }
        let zero_dist = constraints.iter().filter(|c| c.1 == 0.0).map(|c| c.0.max(0.0)).fold(f64::INFINITY, f64::min);
        if zero_dist > 0.3 {
            allowed = allowed.max(CREEP.min(here));
        }
        (allowed, zero_dist)
    }

    /// Speed limit signs, boards and main signals the front passed while moving from s_before to
    /// s_after (route distances). The game asks each of them twice (BaseSignal.onTrainHasPassed):
    /// the first bogie takes a lower limit, the last bogie a higher one (the first one too, where
    /// the sign or signal says so).
    fn pass_signs(&self, train: &mut Train, s_before: f64, s_after: f64) {
        let mut passed: Vec<LimitChange> = Vec::new(); // with the odo of the sign
        for e in &train.signal_routes {
            let rel = e.odo - train.odo;
            if s_before < rel && rel <= s_after {
                let immediate = self.map.signal(&e.signal).is_some_and(|s| s.immediate_limit);
                let limit = e.speed.map(|v| v * KMH);
                passed.push(LimitChange { odo: e.odo, kind: LimitKind::Signal, part: TrainPart::FirstBogie, immediate, limit });
            }
        }
        let mut s = -train.front.1;
        for &seg in &train.route {
            for sign in self.sign_limits.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                let at = s + sign.distance;
                if s_before < at && at <= s_after {
                    let limit = (sign.limit < 999.0).then_some(sign.limit * KMH);
                    let change =
                        LimitChange { odo: train.odo + (at - s_before), kind: sign.kind, part: TrainPart::FirstBogie, immediate: sign.immediate, limit };
                    if sign.supersedes {
                        train.pending_limits.push(LimitChange { part: TrainPart::Front, ..change });
                    }
                    passed.push(change);
                }
            }
            s += self.router.length(seg);
            if s > s_after {
                break;
            }
        }
        for c in passed {
            train.pending_limits.push(LimitChange { odo: c.odo + END_TO_BOGIE, ..c });
            train.pending_limits.push(LimitChange { odo: c.odo + train.length - END_TO_BOGIE, part: TrainPart::LastBogie, ..c });
        }
    }

    // -- movement ------------------------------------------------------------------------

    /// The next signal with routes on the train's way.
    pub fn next_main_signal(&self, train: &Train) -> Option<usize> {
        self.signals_along(train, 0.0, f64::MAX).into_iter().find(|x| !self.map.signals[x.1].routes.is_empty()).map(|x| x.1)
    }

    /// Check: every main signal the front passes has a route set for this train.
    fn count_passed_signals(&mut self, train: &Train, ds: f64) {
        let mut s = -train.front.1;
        for &seg in &train.route {
            if s > ds {
                break;
            }
            for &(d, sig) in self.route_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                if 0.0 < s + d && s + d <= ds {
                    if train.target.is_some_and(|t| t - (s + d) < 1.0) {
                        continue; // stops at the signal (the game's aim point is just past it)
                    }
                    self.stats.signals_passed += 1;
                    let odo = train.odo + s + d;
                    let id = &self.map.signals[sig].id;
                    if !train.signal_routes.iter().any(|e| &e.signal == id && (e.odo - odo).abs() < 1.0) {
                        self.stats.passed_without_route += 1;
                        if self.stats.passed_without_route <= 5 {
                            let name = self.map.signals[sig].name.clone().unwrap_or_else(|| id.clone());
                            self.problems.push(format!(
                                "{}: train {} ({}) passed signal {} without a route",
                                self.clock,
                                train.id,
                                train.describe(),
                                name
                            ));
                        }
                    }
                }
            }
            s += self.router.length(seg);
        }
    }

    /// Move the front ds metres along the route.
    fn advance(&mut self, train: &mut Train, ds: f64) {
        self.count_passed_signals(train, ds);
        let (mut seg, mut dist) = train.front;
        dist += ds;
        while dist > self.router.length(seg) + 1e-9 && train.route.len() > 1 {
            dist -= self.router.length(seg);
            if self.independent.contains(&seg) {
                self.switches.set_path(&train.route[..2]); // a player's train: its driver set it
            }
            train.route.remove(0);
            seg = train.route[0];
            train.trail.push(seg);
        }
        dist = dist.min(self.router.length(seg));
        train.front = (seg, dist);
        if let Some(t) = train.target.as_mut() {
            *t -= ds;
        }
        train.odo += ds;
        let (odo, passed) = (train.odo, train.vias.len());
        train.passed_stop = train.vias.iter().rfind(|v| v.1 <= odo).copied().or(train.passed_stop);
        if train.passed_stop.is_some_and(|(_, at)| train.signal_routes.iter().any(|e| at < e.odo && e.odo <= odo)) {
            train.passed_stop = None;
        }
        train.vias.retain(|v| v.1 > odo);
        self.stats.stops_passed += (passed - train.vias.len()) as u64;
        // keep the trail just long enough
        let (mut total, mut keep) = (0.0, 0);
        let n = train.trail.len();
        for i in (0..n).rev() {
            keep += 1;
            total += if i == n - 1 { dist } else { self.router.length(train.trail[i]) };
            if total >= train.length + if train.driver.is_some() { PLAYER_BACK_MAX } else { 1.0 } {
                break;
            }
        }
        train.trail.drain(..n - keep);
        // in the order the bogies get there: where a limit ends less than a train length before
        // the next one starts, that decides which of them stays
        let odo = train.odo;
        let (mut due, pending): (Vec<_>, Vec<_>) = train.pending_limits.drain(..).partition(|c| c.odo <= odo);
        train.pending_limits = pending;
        due.sort_by(|a, b| a.odo.total_cmp(&b.odo));
        for c in due {
            if c.part == TrainPart::Front {
                // SpeedLimitSignal.applySupersedingLimit
                (train.sign_limit, train.temp_limit, train.signal_limit) = (None, None, None);
                train.limits_from = Some(c.odo);
            }
            let current = match c.kind {
                LimitKind::Signal => &mut train.signal_limit,
                LimitKind::Sign => &mut train.sign_limit,
                LimitKind::TempSign => &mut train.temp_limit,
            };
            let takes = match c.part {
                TrainPart::Front => true,
                TrainPart::FirstBogie => c.immediate || raises(c.limit, *current),
                TrainPart::LastBogie => !c.immediate && raises(*current, c.limit),
            };
            if takes {
                *current = c.limit;
            }
        }
    }

    /// Change ends: the tail becomes the front.
    fn reverse(&mut self, train: &mut Train) {
        let pieces = self.router.tail_of(train.front, &train.trail, train.length);
        let (tail_seg, tail_lo, _) = *pieces.last().unwrap();
        let Some(rev) = self.router.reverse(tail_seg) else { return };
        train.front = (rev, self.router.length(tail_seg) - tail_lo);
        train.trail = pieces.iter().filter_map(|&(s, _, _)| self.router.reverse(s)).collect();
        train.rear_leads = !train.rear_leads;
        self.cancel_all_routes(train); // everything ahead was for the other direction
        // the game's route into the platform stays locked until the train has left it again
        train.held.iter_mut().for_each(|h| h.turned = true);
        train.route = vec![rev];
        train.target = Some(0.0);
        train.stop_odo = train.odo;
        train.furthest = train.odo;
        train.room_odo = f64::INFINITY;
        train.room_back = PLAYER_BACK;
        train.turning = train.driver.map(|_| 0.0); // the player has to walk to the other cab
        train.next_leg = None;
        train.ahead.clear();
        train.ahead_end = false;
        train.ahead_from = f64::MIN;
        train.switch_at = None;
        train.vias.clear();
        train.passed_stop = None;
        train.reserved.clear();
        train.locks.clear();
        train.eoa = train.odo;
        // the limits stay, as in the game (TrainComposition.speedLimits): out of a terminus the
        // train keeps to the limit it came in with until a sign or signal on its way raises it
        train.pending_limits.clear();
        train.limits_from = None;
    }

    /// Is the platform track a train would stand on at pos used by another train?
    fn stop_span_taken(&self, train: &Train, pos: Pos, occupancy: &Occupancy) -> bool {
        let trail = self.router.trail_behind(pos, train.length);
        let pieces: Vec<Piece> = self
            .router
            .tail_of(pos, &trail, train.length)
            .into_iter()
            .map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi))
            .collect();
        conflicts(&pieces, occupancy, Some(train.id)).is_some()
    }

    /// Path from the train to its next stop; may reverse first (at the stop it is at). With
    /// occupancy, platforms where another train stands are avoided if possible.
    fn plan_leg(&mut self, train: &Train, allow_reverse: bool, occupancy: Option<&Occupancy>) -> Option<Leg> {
        let spec = self.spec_of(train, train.stop_key());
        self.plan_leg_to(train, &spec, allow_reverse, occupancy)
    }

    /// The stops the train passes without stopping on its way to a stop, in order.
    fn passed_before(train: &Train, key: StopKey) -> Vec<StopKey> {
        let trip = &train.chain[key.trip];
        let mut out: Vec<StopKey> = (0..key.real)
            .rev()
            .take_while(|&i| trip.passes(i))
            .map(|real| StopKey { trip: key.trip, real })
            .take_while(|k| train.state == State::Running || train.leg.as_ref().is_none_or(|l| l.stop.trip != k.trip || k.real > l.stop.real))
            .filter(|k| train.state != State::Running || train.vias.iter().any(|v| v.0 == *k))
            .collect();
        out.reverse();
        out
    }

    /// The way from a position over the stop points of the stops it passes: metres, segments,
    /// the position behind them and their distances. None: no such way without turning.
    /// `timetabled`: past each stop in the direction the timetable gives.
    fn way_over(&self, start: Pos, vias: &[StopKey], train: &Train, timetabled: bool) -> Option<(f64, Vec<SegId>, Pos, Vec<(StopKey, f64)>)> {
        let (mut length, mut segments, mut at, mut out) = (0.0, vec![start.0], start, Vec::new());
        for &key in vias {
            let spec = self.spec_of(train, key);
            let candidates = self.router.stop_candidates(&spec.station, &spec.platforms(), Some(train.length));
            let only = self.timetabled_direction(train, key).filter(|_| timetabled);
            let (_, way, segs, pos) = candidates
                .into_iter()
                .filter(|c| only.is_none_or(|d| d == c.1))
                .filter_map(|(platform, _, pos)| {
                    let (way, segs) = self.router.path_over(at, pos, &spec.via)?;
                    Some((way + if Some(&platform) != spec.platform.as_ref() { 1e5 } else { 0.0 }, way, segs, pos))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))?;
            length += way;
            segments.extend_from_slice(&segs[1..]);
            out.push((key, length));
            at = pos;
        }
        Some((length, segments, at, out))
    }

    fn plan_leg_to(&mut self, train: &Train, stop: &StopSpec, allow_reverse: bool, occupancy: Option<&Occupancy>) -> Option<Leg> {
        let vias = Self::passed_before(train, stop.key);
        let mut leg = None;
        if !vias.is_empty() {
            leg = self.plan_leg_over(train, stop, &vias, allow_reverse, occupancy, false);
        }
        let leg = leg.or_else(|| self.plan_leg_over(train, stop, &[], allow_reverse, occupancy, false));
        match self.timetabled_direction(train, stop.key) {
            Some(direction) if !stop.any_platform && leg.as_ref().is_none_or(|l| l.direction != direction) => {
                self.plan_leg_timetabled(train, stop.key, &vias, allow_reverse, occupancy)
            }
            _ => leg,
        }
    }

    /// The platform direction in which the train has to come into a stop: the game turns it where
    /// the timetable has a turn and nowhere else, however long the way is then
    /// (Timetable.getInitialDirection, ControlCenterTrip._createRouteSectionsTo). None at the
    /// first stop of a trip: the export doesn't have the turns between two trips.
    fn timetabled_direction(&self, train: &Train, key: StopKey) -> Option<usize> {
        let trip = train.chain.get(key.trip).filter(|_| key.real > 0)?;
        let known = self.directions.borrow().get(&trip.id).cloned();
        let directions = known.unwrap_or_else(|| {
            // not from a platform the train has changed to since
            let planned = self.data.timetables.get(&trip.id).filter(|t| t.stops.len() == trip.stops.len()).unwrap_or(trip);
            let directions = self.stop_directions(planned).map(Arc::new);
            self.directions.borrow_mut().insert(trip.id, directions.clone());
            directions
        })?;
        directions.get(*trip.real.get(key.real)?).copied()
    }

    /// The way to a stop in the timetable's directions. The game plans it from stop to stop: with no
    /// way to one of them it ends at the one before, also where the train would not stop.
    fn plan_leg_timetabled(&mut self, train: &Train, key: StopKey, passed: &[StopKey], allow_reverse: bool, occupancy: Option<&Occupancy>) -> Option<Leg> {
        let stops: Vec<StopKey> = passed.iter().copied().chain([key]).collect();
        (0..stops.len()).rev().find_map(|i| {
            let direction = self.timetabled_direction(train, stops[i]);
            let spec = StopSpec { alts: vec![], any_platform: true, direction, ..self.spec_of(train, stops[i]) };
            self.plan_leg_over(train, &spec, &stops[..i], allow_reverse, occupancy, true)
        })
    }

    /// Is there no way on from here in the timetable's direction? The train stays, as in the game,
    /// which tries again every 5 s (executeCurrentCommand).
    fn no_way_on(&mut self, train: &mut Train, now: f64) -> bool {
        if train.has_way_on() {
            return false;
        }
        if now >= train.no_way_until {
            let Some(key) = self.peek_next_stop(train).filter(|k| self.timetabled_direction(train, *k).is_some()) else { return false };
            let spec = self.spec_of(train, key);
            let any = StopSpec { any_platform: true, ..self.spec_of(train, key) };
            // with no way in the other direction either the stop is skipped (`leave`)
            if self.plan_leg_to(train, &spec, true, None).is_some() || self.plan_leg_to(train, &any, true, None).is_none() {
                return false;
            }
            train.no_way_until = now + NO_WAY_RETRY / 60.0;
        }
        train.waiting_for = Some(NO_WAY);
        true
    }

    fn plan_leg_over(&mut self, train: &Train, stop: &StopSpec, passed: &[StopKey], allow_reverse: bool, occupancy: Option<&Occupancy>, timetabled: bool) -> Option<Leg> {
        type Way = (f64, f64, Arc<Vec<SegId>>, bool, String, usize, Vec<(StopKey, f64)>, bool);
        let mut best: Option<Way> = None;
        // the best one that neither turns nor is stranded, and whether the timetable's platform is
        let mut onward: Option<Way> = None;
        let mut platform_stranded = false;
        let reverse_options: &[bool] = if allow_reverse { &[false, true] } else { &[false] };
        for &reverse_first in reverse_options {
            let start = if reverse_first {
                let pieces = self.router.tail_of(train.front, &train.trail, train.length);
                let (tail_seg, tail_lo, _) = *pieces.last().unwrap();
                match self.router.reverse(tail_seg) {
                    Some(r) => (r, self.router.length(tail_seg) - tail_lo),
                    None => continue,
                }
            } else {
                train.front
            };
            let Some((before, first, from, vias)) = self.way_over(start, passed, train, timetabled) else { continue };
            for (platform, direction, pos) in self.router.stop_candidates(&stop.station, &stop.platforms(), Some(train.length)) {
                if stop.direction.is_some_and(|d| d != direction) {
                    continue;
                }
                let Some((length, segments)) = self.router.path_over(from, pos, &stop.via) else { continue };
                let length = before + length;
                let mut cost = length
                    + if reverse_first { REVERSE_PENALTY } else { 0.0 }
                    // the game keeps the timetable's platform unless it switches (see maybe_replan)
                    + if Some(&platform) != stop.platform.as_ref() { 1e5 } else { 0.0 };
                if let Some(occ) = occupancy {
                    if self.stop_span_taken(train, pos, occ) {
                        cost += 1e6;
                    }
                }
                let stranded = self.router.passes_dead_end(from, pos, &segments);
                platform_stranded |= stranded && !reverse_first && Some(&platform) == stop.platform.as_ref();
                let segments = if passed.is_empty() { segments } else { Arc::new([&first[..], &segments[1..]].concat()) };
                let way = (cost, length, segments, reverse_first, platform, direction, vias.clone(), stranded);
                if !stranded && !reverse_first && onward.as_ref().is_none_or(|b| cost < b.0) {
                    onward = Some(way.clone());
                }
                if best.as_ref().is_none_or(|b| cost < b.0) {
                    best = Some(way);
                }
            }
        }
        if best.is_none() && !passed.is_empty() {
            return None;
        }
        // On to the timetable's platform there is only a way past a signal where routes end. The game
        // finds none there (or stops at that signal): another platform then, but no turning where
        // the timetable has none. (At its first stop a trip may start the other way round.)
        let turns_unplanned = stop.key.real > 1 && !train.stop_at(StopKey { real: stop.key.real - 1, ..stop.key }).turn_around;
        let stranded = platform_stranded && best.as_ref().is_some_and(|b| b.7 || b.3 && turns_unplanned);
        if stranded && onward.is_some() {
            best = onward;
        } else if (best.is_none() || stranded) && !stop.any_platform {
            // the listed platforms cannot be reached (game data): any platform of the station
            let listed = stop.platforms();
            let others: Vec<String> = self
                .map
                .stations
                .get(&stop.station)
                .map(|st| st.platforms.iter().map(|p| p.number.clone()).filter(|p| !listed.contains(p)).collect())
                .unwrap_or_default();
            if !others.is_empty() {
                let alt = StopSpec {
                    station: stop.station.clone(),
                    platform: stop.platform.clone(),
                    alts: others,
                    any_platform: true,
                    via: stop.via.clone(),
                    direction: stop.direction,
                    key: stop.key,
                };
                if let Some(leg) = self.plan_leg_to(train, &alt, allow_reverse && !stranded, occupancy).filter(|l| !stranded || !l.stranded) {
                    self.stats.platform_fallback += 1;
                    return Some(leg);
                }
            }
        }
        let (_, length, segments, reverse_first, platform, direction, vias, stranded) = best?;
        Some(Leg { segments, length, stop: stop.key, reverse_first, platform, direction, vias, stranded })
    }

    /// The route sections of the train's trip (#ControlCenterTrip.routeSections): those up to the
    /// last stop planned, and those it has not left yet (RouteSection.onTrainHasLeft). Also
    /// the odo at which it leaves the next one.
    fn route_sections(&self, train: &Train) -> (usize, f64) {
        let last_stop = train.stop_points().last().map_or(0.0, |p| p.s);
        let ends: Vec<f64> = self.signals_along(train, 0.0, last_stop).iter().filter(|x| x.2 && self.ends_section_of(train, x.0, x.1)).map(|x| x.0).collect();
        // the ends of sections under the train, in m behind its front; it reaches to its last bogie
        let length = train.length - END_TO_BOGIE;
        let mut under: Vec<f64> = Vec::new();
        let mut back = 0.0;
        for (seg, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length) {
            let ends = |i: usize| self.ends_section(i) && !self.map.signals[i].shunting_sign;
            for &i in self.map.signals_by_segment.get(&seg).into_iter().flatten().filter(|&&i| ends(i)) {
                let d = self.map.signals[i].distance;
                if lo < d && d < hi && back + hi - d < length {
                    under.push(back + hi - d);
                }
            }
            back += hi - lo;
        }
        let next = under.iter().map(|b| length - b).chain(ends.first().map(|s| s + length)).fold(f64::INFINITY, f64::min);
        (ends.len() + under.len() + 1, train.odo + next)
    }

    /// Plan on behind the stop the train runs to or stands at, as the game does: its trip has
    /// the route sections to one more stop while there are at most ten of them, and those of
    /// the next trip too, up to where the train changes ends.
    fn plan_ahead(&mut self, train: &mut Train) {
        if train.ahead_end || train.odo < train.ahead_from {
            return;
        }
        loop {
            let stands = train.state == State::Dwell;
            let (sections, next_left) = self.route_sections(train);
            if sections > SECTIONS_AHEAD {
                train.ahead_from = next_left;
                return;
            }
            let Some(here) = train.leg.clone() else { return };
            let last = match train.ahead.back().or(train.next_leg.as_ref().filter(|_| stands)) {
                Some(leg) => leg.clone(),
                None if stands => Leg { stop: train.stop_key(), ..here },
                None => here,
            };
            if stands && !train.has_way_on() {
                // from where it stands: a player may stop short of the stop point
                train.route = vec![train.front.0];
                train.target = Some(0.0);
                train.vias.clear();
            }
            let s_last = train.stop_points().last().map_or(0.0, |p| p.s);
            let Some(leg) = self.pos_at(train, s_last).and_then(|pos| self.leg_after(train, &last, pos)) else {
                train.ahead_end = true;
                return;
            };
            train.route.extend_from_slice(&leg.segments[1..]);
            let odo = train.odo;
            train.vias.extend(leg.vias.iter().map(|&(key, s)| (key, odo + s_last + s)));
            train.ahead.push_back(leg);
        }
    }

    /// The leg behind another one that ends at `pos`. None: the train changes ends there, or
    /// has no way on.
    fn leg_after(&mut self, train: &mut Train, last: &Leg, pos: Pos) -> Option<Leg> {
        let key = Self::key_after(train, last.stop)?;
        let first = train.stop_at(key);
        if key.trip > last.stop.trip && first.is_where(train.stop_at(last.stop), &last.platform) {
            return Some(Leg { segments: Arc::new(vec![pos.0]), length: 0.0, stop: key, reverse_first: false, vias: vec![], ..last.clone() });
        }
        // as if it stood there
        let end = train.route.iter().position(|&seg| seg == pos.0)?;
        let trail = [&train.trail[..], &train.route[1..(end + 1).max(1)]].concat();
        let front = std::mem::replace(&mut train.front, pos);
        let trail = std::mem::replace(&mut train.trail, trail);
        let state = std::mem::replace(&mut train.state, State::Dwell);
        let leg = train.leg.replace(last.clone());
        let spec = self.spec_of(train, key);
        let next = self.plan_leg_to(train, &spec, true, None);
        (train.front, train.trail, train.state, train.leg) = (front, trail, state, leg);
        next.filter(|l| !l.reverse_first && l.length > 0.0)
    }

    /// Advance the timetable pointer to the next stop the train stops at (next trip at a trip's end).
    fn next_stop(&mut self, train: &mut Train) -> NextStop {
        train.stop_index += 1;
        if train.stop_index >= train.n_real() {
            self.stats.trips_done += 1;
            train.trip_index += 1;
            train.stop_index = 0;
            if train.trip().is_none() {
                return NextStop::End;
            }
            if train.trip().is_some_and(|t| t.is_service_run) {
                train.load = 0.0; // whoever is still on board gets off before a service run
            }
            // a chained trip usually starts where the last one ended: same stop
            let first = train.stop().unwrap().clone();
            if let Some(leg) = &train.leg {
                if first.is_where(train.stop_at(leg.stop), &leg.platform) {
                    train.depart_at = train.stop_departure(train.stop_key());
                    return NextStop::Same;
                }
            }
        }
        while train.stop_index > 0 && train.chain[train.trip_index].passes(train.stop_index) {
            train.stop_index += 1;
        }
        NextStop::Next
    }

    /// Leave the current stop towards the next one.
    fn depart(&mut self, train: &mut Train) {
        let left = train.leg.as_ref().map(|l| l.stop).filter(|&k| train.state == State::Dwell && k == train.stop_key());
        let exit = left.and_then(|stop| Some((stop, train.exit_departure(stop)?)));
        self.leave(train);
        train.exit = exit.filter(|_| train.state != State::Dwell).and_then(|(stop, departure)| {
            let signal = self.signals_along(train, 0.0, f64::MAX).into_iter().find(|x| x.2 && self.ends_section_of(train, x.0, x.1))?;
            Some(Exit { stop, departure, signal_odo: train.odo + signal.0 })
        });
        if train.state != State::Dwell {
            train.passed_stop = left.map(|stop| (stop, train.odo));
        }
    }

    /// `depart` without the rule for the siding.
    fn leave(&mut self, train: &mut Train) {
        match self.next_stop(train) {
            NextStop::End => {
                if train.driver.is_some() {
                    train.parked = true; // wait for the hand-back
                } else {
                    self.remove(train, RemoveReason::Finished);
                }
                return;
            }
            NextStop::Same => {
                let key = train.stop_key();
                if let Some(leg) = &mut train.leg {
                    leg.stop = key;
                }
                if train.ahead.front().is_some_and(|l| l.stays() && l.stop == key) {
                    train.ahead.pop_front();
                    train.take_next();
                } else {
                    self.drop_ahead(train, 0.0);
                }
                self.schedule_preclear(train);
                train.turn_pending = !train.drives_on() && self.needs_turn(train); // the next trip may leave the other way
                let dwell = train.stop().map_or(0.0, Self::min_dwell);
                train.ready_at = train.ready_at.max(self.clock.minutes + dwell); // the time to board starts anew
                return; // dwell on: the next trip starts here
            }
            NextStop::Next => {}
        }
        let pre = train.next_leg.take();
        if let Some(pre) = pre {
            // the way may end at a stop it would pass (`plan_leg_timetabled`)
            if pre.stop.trip == train.trip_index && (1..=train.stop_index).contains(&pre.stop.real) || pre.stop == train.stop_key() {
                train.stop_index = pre.stop.real;
                // the route out of the station is set already: drive the planned path
                train.leg = Some(Leg { reverse_first: false, ..pre });
                train.state = State::Running;
                train.stopped_since = None;
                train.ahead_from = f64::MIN;
                return;
            }
        }
        self.drop_ahead(train, 0.0);
        let Some(leg) = self.plan_leg(train, true, None) else {
            self.stats.unroutable += 1;
            let s = train.stop().unwrap();
            self.problems.push(format!(
                "{}: train {} ({}): no path to {}/{}, stop skipped",
                self.clock,
                train.id,
                train.describe(),
                s.station,
                s.platform.as_deref().unwrap_or("?")
            ));
            // try the stop after it
            return self.leave(train);
        };
        if leg.reverse_first {
            self.reverse_at_stop(train);
        }
        train.stop_index = leg.stop.real;
        train.take_path(&leg);
        train.leg = Some(leg);
        train.state = State::Running;
        train.stopped_since = None;
    }

    /// When the route out of the station may be set: departureSignalDelay before the
    /// departure (InterlockingManager._allowsDepartureClearance: math.random(min, max) s).
    fn schedule_preclear(&self, train: &mut Train) {
        train.ahead_from = f64::MIN;
        // the route out may be set from the longest departure signal delay before the
        // departure on; the delay of its own route decides (clearance_denied)
        if train.stop().is_some_and(|s| !s.stop_at_station && !s.wait_for_departure) {
            train.preclear_at = Some(f64::NEG_INFINITY); // it doesn't wait for its time
            return;
        }
        let delay = self.clearance.max_departure_delay();
        train.preclear_at = Some(if delay > 0.0 { train.depart_at - delay / 60.0 } else { f64::NEG_INFINITY });
    }

    /// The stop the train leaves for next, without moving the timetable pointer; None at
    /// the end of the chain or when the next trip starts where it stands.
    fn peek_next_stop(&self, train: &Train) -> Option<StopKey> {
        train.trip()?;
        let mut index = train.stop_index + 1;
        if index < train.n_real() {
            while train.chain[train.trip_index].passes(index) {
                index += 1;
            }
            return Some(StopKey { trip: train.trip_index, real: index });
        }
        if train.trip_index + 1 >= train.chain.len() {
            return None;
        }
        let nxt = &train.chain[train.trip_index + 1];
        if nxt.real.is_empty() {
            return None;
        }
        let first = nxt.real_stop(0);
        if let Some(leg) = &train.leg {
            if first.is_where(train.stop_at(leg.stop), &leg.platform) {
                return None;
            }
        }
        Some(StopKey { trip: train.trip_index + 1, real: 0 })
    }

    /// The stop the train leaves for from here, also when its next trip starts where it stands.
    fn way_on(&self, train: &Train) -> Option<StopKey> {
        self.peek_next_stop(train).or_else(|| {
            let next = train.chain.get(train.trip_index + 1).filter(|t| train.stop_index + 1 >= train.n_real() && t.real.len() > 1)?;
            let real = (1..next.real.len()).find(|&i| !next.passes(i))?;
            Some(StopKey { trip: train.trip_index + 1, real })
        })
    }

    /// Is the train at the end of its trip, with a next trip for passengers from the same platform?
    fn next_trip_boards_here(&self, train: &Train) -> bool {
        train.stop_index + 1 >= train.n_real()
            && train.chain.get(train.trip_index + 1).is_some_and(|t| !t.is_service_run && !t.real.is_empty())
            && self.peek_next_stop(train).is_none()
    }

    /// Does the next trip start at once (Timetable.dontCloseDoorsAtStop)? The doors stay open for
    /// it, or open for it after a service run.
    fn next_trip_starts_at_once(&self, train: &Train) -> bool {
        let opens = train.stop().is_some_and(|s| s.open_doors);
        (train.doors == Doors::Open || (train.doors == Doors::Closed && opens && !train.boards_at_stop())) && self.next_trip_boards_here(train)
    }

    /// min a train stands at least at a stop with doors, also where they stay shut
    /// (TrainAIController.updateWaitForDeparture: boardingTime).
    fn min_dwell(stop: &Stop) -> f64 {
        if stop.open_doors && stop.stop_at_station { MIN_DWELL / 60.0 } else { 0.0 }
    }

    /// Is it time to leave the stop, whatever the signal shows
    /// (TrainAIController.updateWaitForDeparture)? A service run, a train at or behind the last
    /// passenger stop of its trip or at a stop without doors leaves up to 1.5 min early; one
    /// that doesn't stop here for the timetable does not wait at all.
    fn time_to_leave(&self, train: &Train, now: f64) -> bool {
        let (Some(trip), Some(stop)) = (train.trip(), train.stop()) else { return true };
        if now < train.ready_at || train.turn_pending {
            return false;
        }
        if !stop.stop_at_station && !stop.wait_for_departure {
            return true;
        }
        let may_leave_early = !stop.wait_for_departure
            && (trip.is_service_run || trip.passengers_end_by(train.stop_index) || (!stop.open_doors && !stop.force_show_pis));
        now >= train.depart_at - if may_leave_early { LEAVE_EARLY } else { 0.0 }
    }

    /// Track without routes at this place (CCUtils.getOperationMode)?
    fn is_independent(&self, pos: Pos) -> bool {
        self.map.segments.get(&pos.0).is_some_and(|s| s.operation_mode(pos.1) == Some(INDEPENDENT))
    }

    /// Does the next main signal within 250 m (where the switches lead now) let the train
    /// leave? The doors stay open until then. Not asked at the end of a trip. The server sets
    /// routes only up to the next stop, so a signal behind that one doesn't count.
    fn signal_lets_leave(&self, train: &Train, now: f64) -> bool {
        if train.stop_index + 1 >= train.n_real() || train.preclear_at.is_none() {
            return true;
        }
        let range = if self.is_independent(train.front) { DEPARTURE_SIGNAL_RANGE_INDEPENDENT } else { DEPARTURE_SIGNAL_RANGE };
        let range = match &train.next_leg {
            Some(_) => train.target.unwrap_or(f64::INFINITY).min(range),
            None => range,
        };
        let (mut seg, mut s) = (train.front.0, -train.front.1);
        while s < range {
            for &(d, sig) in self.route_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                if s + d > -0.5 && s + d < range {
                    let id = &self.map.signals[sig].id;
                    return train.signal_routes.iter().any(|e| &e.signal == id && e.odo > train.odo - 1.0 && now >= e.clear_at);
                }
            }
            s += self.router.length(seg);
            match self.switches.next(seg) {
                Some(next) => seg = next,
                None => break,
            }
        }
        true
    }

    /// The signal keeps the train at its stop: another platform may be free
    /// (updateAlternativePlatform, from 0.1 min before the departure on). True: it stood
    /// there too long and was removed.
    fn wait_for_signal(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) -> bool {
        if train.signal_wait.is_none() {
            self.stats.signal_waits += 1;
        }
        let since = *train.signal_wait.get_or_insert(now);
        self.replan_at_stop(train, now, occupancy);
        if now < train.depart_at || self.waits_for_timetable(train, now) {
            train.signal_wait = Some(now);
        } else if (now - since) * 60.0 > STUCK_LIMIT {
            self.remove(train, RemoveReason::Stuck);
            return true;
        }
        false
    }

    /// At a stop with the signal out of it at stop: another platform at the next one may be free.
    fn replan_at_stop(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) {
        let set_to_stop = train.target.is_some_and(|t| train.eoa - train.odo >= t - 0.5);
        if now >= train.depart_at - REPLAN_ETA && train.next_leg.is_some() && !set_to_stop {
            self.maybe_replan(train, now, occupancy);
        }
    }

    /// Does the train leave its stop the other way? (Its next leg starts reversed.)
    fn needs_turn(&mut self, train: &Train) -> bool {
        let Some(key) = self.way_on(train) else { return false };
        let spec = self.spec_of(train, key);
        self.plan_leg_to(train, &spec, true, None).is_some_and(|l| l.reverse_first)
    }

    /// Change ends at the stop when the next leg starts the other way: the front goes to the
    /// other end now, so the routes out can be set. An AI driver leaves the cab TURN_DEACTIVATE
    /// after arriving (the clients see the turn then), and the train leaves no earlier than the
    /// driver can walk to the other end and set up the cab. Players do that when they like.
    fn turn_at_stop(&mut self, train: &mut Train, now: f64) -> bool {
        train.turn_pending = false;
        let Some(key) = self.way_on(train) else { return false };
        let spec = self.spec_of(train, key);
        match self.plan_leg_to(train, &spec, true, None) {
            Some(leg) if leg.reverse_first => {}
            _ => return false,
        }
        self.reverse_at_stop(train);
        self.stats.turnarounds += 1;
        if train.driver.is_none() {
            let leaves = train.stopped_since.unwrap_or(now) + TURN_DEACTIVATE / 60.0;
            Self::change_cab(train, now.max(leaves));
        }
        true
    }

    /// Changes the direction of a train where it stands, which may be short of its stop point.
    fn reverse_at_stop(&mut self, train: &mut Train) {
        let short = (train.stop_odo - train.odo).max(0.0);
        let exit = self.exit_passed(train, short);
        let up_to_stop = self.reversed_ahead(train, short);
        self.reverse(train);
        train.short = short;
        train.exit_behind = exit.map(|x| train.odo - x);
        train.trail.splice(0..0, up_to_stop); // where it goes if it moves up
    }

    /// The AI driver leaves the cab at `at` and walks to the other one.
    fn change_cab(train: &mut Train, at: f64) {
        let fast = train.stop().is_some_and(|s| s.fast_turn_around);
        let walk = (train.length / WALK_SPEED).min(if fast { WALK_FAST } else { f64::INFINITY });
        train.cab_change_at = at;
        train.turning_until = at + (walk + TURN_ACTIVATE) / 60.0;
        train.ready_at = train.ready_at.max(train.turning_until);
    }

    /// Does the rear of the train still stand past a signal of the other direction, at most d
    /// metres? The game sets no route from there before the rear is past it
    /// (RouteSection.canTurnAround).
    fn rear_past_signal(&self, train: &Train, d: f64) -> bool {
        self.signal_at_rear(train, d).is_some()
    }

    /// How far from its rear the last signal of the other direction is that a train which stopped
    /// `short` metres before its stop point stands past, though it would not stand past it there.
    fn exit_passed(&self, train: &Train, short: f64) -> Option<f64> {
        self.signal_at_rear(train, (short - EXIT_CLEAR).min(PLAYER_STOP_TOLERANCE))
    }

    /// The way from the front of a train to `d` metres ahead of it, for a train going the other
    /// way: the segments in front of the one it is on.
    fn reversed_ahead(&self, train: &Train, d: f64) -> Vec<SegId> {
        let mut left = d - (self.router.length(train.front.0) - train.front.1);
        let mut out = Vec::new();
        for &seg in train.route.iter().skip(1) {
            if left <= 0.0 {
                break;
            }
            let Some(back) = self.router.reverse(seg) else { break };
            out.insert(0, back);
            left -= self.router.length(seg);
        }
        out
    }

    /// Metres from the rear of the train to the furthest signal of the other direction under it, at
    /// most `d`.
    fn signal_at_rear(&self, train: &Train, d: f64) -> Option<f64> {
        let mut found = None;
        let mut left = d;
        if left <= 0.0 {
            return None;
        }
        for (seg, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length).into_iter().rev() {
            let Some(rev) = self.router.reverse(seg) else { break };
            let end = hi.min(lo + left);
            let length = self.router.length(seg);
            let signals = self.route_signals.get(&rev).map_or(&[][..], |v| v.as_slice());
            for at in signals.iter().map(|x| length - x.0).filter(|&at| lo < at && at < end) {
                found = Some((d - left + at - lo).max(found.unwrap_or(0.0)));
            }
            left -= hi - lo;
            if left <= 0.0 {
                break;
            }
        }
        found
    }

    /// Has a player's train made the stop it runs to, by the game's own rule: does enough of it
    /// stand at the platform (TaskStopAtPlatform.isAtPlatform, Station.isAtPlatform)? In a long
    /// siding that is far before the stop point.
    fn is_at_stop(&self, train: &Train) -> bool {
        let to_stop = train.target.unwrap_or(f64::INFINITY);
        if to_stop <= PLAYER_AT_POINT {
            return true;
        }
        // one far from the stop point may only be waiting at a signal on the way there
        let waits = train.eoa - train.odo < to_stop - 0.5 && train.cab_rear_leads == train.rear_leads;
        if to_stop > PLAYER_STOP_TOLERANCE && waits {
            return false;
        }
        let (Some(stop), Some(leg)) = (train.stop(), &train.leg) else { return false };
        let platform = self.map.stations.get(&stop.station).and_then(|s| s.platform(&leg.platform));
        let Some((platform, (from, to))) = platform.and_then(|p| Some((p, p.range.filter(|_| !p.segments.is_empty())?))) else {
            return to_stop <= PLAYER_STOP_TOLERANCE; // the map doesn't say where it is
        };
        let last = platform.segments.len() - 1;
        let track: Vec<Piece> = platform
            .segments
            .iter()
            .enumerate()
            .map(|(i, &seg)| self.router.canonical_piece(seg, if i == 0 { from } else { 0.0 }, if i == last { to } else { self.router.length(seg) }))
            .collect();
        let turns = stop.turn_around
            || train.stop_index + 1 >= train.n_real() && train.chain.get(train.trip_index + 1).is_some_and(|t| t.stops.first().is_some_and(|s| s.turn_around));
        let share = if turns { AT_PLATFORM_TURNING } else { AT_PLATFORM };
        // the game's trains reach from bogie to bogie; at each end this much may stand outside
        let length = train.length - 2.0 * END_TO_BOGIE;
        let outside = 0.5 * (1.0 - share) * length;
        let body = self.router.tail_of(train.front, &train.trail, train.length);
        let touches = |a: f64, b: f64| {
            let mut s = 0.0; // m behind the front
            body.iter().any(|&(seg, lo, hi)| {
                let (near, far) = (a.max(s), b.min(s + hi - lo));
                let piece = self.router.canonical_piece(seg, hi - (far - s), hi - (near - s));
                s += hi - lo;
                near < far && track.iter().any(|t| t.0 == piece.0 && piece.1 < t.2 && t.1 < piece.2)
            })
        };
        touches(END_TO_BOGIE, END_TO_BOGIE + outside) && touches(END_TO_BOGIE + length - outside, END_TO_BOGIE + length)
    }

    /// A train of the server's that a player left past the signal it leaves by (it stopped short,
    /// `exit_behind`) moves up to its stop point, with its doors closed. Here it does so at once.
    /// The clients see it from the cab it came in with until it is there, so that their trains roll
    /// up; then the driver changes ends. True: it does nothing else meanwhile.
    fn move_up(&mut self, train: &mut Train, now: f64, occupancy: &mut Occupancy) -> bool {
        if let Some(until) = train.moving_up {
            if now < until {
                return true;
            }
            train.moving_up = None;
            Self::change_cab(train, now);
            if std::mem::take(&mut train.reopens) && train.state == State::Dwell {
                self.open_doors(train, false);
            }
            return false;
        }
        let Some(exit) = train.exit_behind else { return false };
        train.speed = 0.0;
        match train.doors {
            Doors::Open => {
                train.reopens = true;
                self.close_doors(train, now);
                return true;
            }
            Doors::Closing if now < train.closing_until => return true,
            _ => train.doors = Doors::Closed,
        }
        let keep_apart = std::mem::replace(&mut self.keep_apart, true);
        self.look_around(train);
        self.keep_apart = keep_apart;
        let metres = train.short.min(train.room_back);
        if metres < train.odo - exit + EXIT_CLEAR {
            // another train stands there: as soon as it is gone
            train.waiting_for = Some(PAST_EXIT);
            let since = *train.signal_wait.get_or_insert(now);
            if (now - since) * 60.0 > STUCK_LIMIT {
                self.remove(train, RemoveReason::Stuck);
            }
            return true;
        }
        train.signal_wait = None;
        self.move_back(train, metres);
        self.stats.moved_up += 1;
        self.log.push(format!("{}: train {} ({}) moved up by {metres:.0} m: it stood past its exit signal", self.clock, train.id, train.describe()));
        for piece in self.router.tail_of(train.front, &train.trail, train.length) {
            let (seg, lo, hi) = self.router.canonical_piece(piece.0, piece.1, piece.2);
            occupancy.entry(seg).or_default().push((lo, hi, train.id));
        }
        self.physical = None;
        train.cab_rear_leads = !train.rear_leads;
        train.moving_up = Some(now + (metres / MOVE_UP_SPEED + MOVE_UP_EXTRA) / 60.0);
        true
    }

    /// Set the route out of the station before departure: plan the path to the next stops,
    /// if that was not done on the way here, and extend the authority along it (the train
    /// stays until its departure).
    fn preclear(&mut self, train: &mut Train, occupancy: &mut Occupancy) {
        self.plan_ahead(train);
        train.take_next();
        if !train.has_way_on() {
            train.preclear_at = None; // not possible: routes at departure
            return;
        }
        self.extend_authority(train, occupancy);
    }

    /// Extend the movement authority block by block as far as the game would set routes.
    /// False: the next block is not given now.
    fn extend_authority(&mut self, train: &mut Train, occupancy: &mut Occupancy) -> bool {
        if train.exit_behind.is_some() {
            // there is no route to set from that signal, so the switches behind it would stay as they are
            train.blocked_by = None;
            train.waiting_for = Some(PAST_EXIT);
            return false;
        }
        for _ in 0..8 {
            if !self.request_authority(train, occupancy) {
                if train.state == State::Running && train.target.is_some_and(|t| train.eoa - train.odo >= t - 0.5) {
                    train.blocked_by = None; // only the way on from its next stop waits
                    return true;
                }
                return train.blocked_by.is_none() && train.waiting_for.is_none();
            }
            if train.eoa >= train.odo + self.route_length(train) - 0.5 {
                break;
            }
        }
        true
    }

    /// Give up the path behind route distance s, a stop point, with its routes (another path).
    fn drop_ahead(&mut self, train: &mut Train, s: f64) {
        train.ahead_end = false;
        train.ahead_from = f64::MIN;
        if s <= 0.0 {
            train.next_leg = None;
        }
        train.ahead.clear();
        let end = train.odo + s;
        self.cancel_routes(train, &mut |_, e| e.odo < end - 0.5);
        train.reserved.retain(|p| p.3 <= end + 0.01);
        train.locks.retain(|l| l.1 <= end + 0.01);
        train.vias.retain(|v| v.1 < end - 0.5);
        if train.eoa > end {
            train.eoa = end;
            train.eoa_is_signal = false;
        }
        train.target = Some(s);
        let mut at = -train.front.1;
        let n = train.route.iter().position(|&seg| {
            at += self.router.length(seg);
            at >= s - 1e-6
        });
        train.route.truncate(n.map_or(train.route.len(), |n| n + 1));
    }

    fn arrive(&mut self, train: &mut Train, now: f64) {
        train.state = State::Dwell;
        train.speed = 0.0;
        train.stopped_since = Some(now);
        let stop = train.stop().unwrap().clone();
        if train.driver.is_some() {
            self.notify_stop(train); // the player opens the doors himself
        } else if train.boards_at_stop() {
            self.open_doors(train, true);
        } else {
            self.notify_stop(train); // no doors: displays still move on
        }
        train.ready_at = now + Self::min_dwell(&stop);
        train.depart_at = train.stop_departure(train.stop_key());
        train.stop_odo = train.odo + train.target.unwrap_or(0.0).max(0.0);
        train.take_next(); // the way on, planned and perhaps set already
        self.schedule_preclear(train);
        // the AI changes ends before its next trip starts; players do it when they like
        let goes_on = if train.driver.is_some() { train.has_way_on() } else { train.drives_on() };
        train.turn_pending = !goes_on && self.needs_turn(train);
    }

    /// Blocked for a while: another platform of the stop, or another way to the same one.
    fn maybe_replan(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) {
        if !self.other_platform(train, now, occupancy) {
            self.take_detour(train, now, occupancy);
        }
    }

    /// Does the train wait at the end of its routes? The seconds since then
    /// (RouteSection.getWaitingTime).
    fn waited(train: &mut Train, now: f64) -> Option<f64> {
        let since = *train.blocked_since.get_or_insert(now);
        let near = (train.eoa - train.odo).max(0.0) / clearance::ETA_SPEED / 60.0 <= REPLAN_ETA;
        near.then_some((now - since) * 60.0)
    }

    /// ControlCenterTrip.updateAlternativePlatform: a train waiting at the end of its routes
    /// for 10 s, whose next route gets no clearance, runs to the first alternative platform
    /// of its stop (in the timetable's order) whose route would get it.
    fn other_platform(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) -> bool {
        if Self::waited(train, now).is_none_or(|w| w < REPLAN_AFTER) || now < train.replan_at {
            return false;
        }
        // at a stop: the way out of it, planned already
        let at_stop = train.state == State::Dwell;
        let Some(old) = (if at_stop { train.next_leg.clone() } else { train.leg.clone() }) else { return false };
        train.replan_at = now + REPLAN_RETRY / 60.0;
        let s_eoa = (train.eoa - train.odo).max(0.0);
        // the route it waits for leads to a stop it passes: only that one's platforms count
        let passed = train.vias.iter().find(|v| v.1 > train.odo + s_eoa && old.vias.iter().any(|w| w.0 == v.0)).map(|v| v.0);
        if let Some(key) = passed {
            return self.other_platform_to_pass(train, key, &old, s_eoa, occupancy);
        }
        let spec = self.spec_of(train, old.stop);
        let mut found = None;
        for alt in spec.alts.iter().filter(|&p| *p != old.platform) {
            // the same way round as to the timetable's platform (updateAlternativePlatform)
            let direction = Some(old.direction);
            let only =
                StopSpec { station: spec.station.clone(), platform: Some(alt.clone()), alts: vec![], any_platform: true, via: spec.via.clone(), direction, key: old.stop };
            let Some(leg) = self.plan_leg_to(train, &only, false, None) else { continue };
            if self.would_get_clearance(train, &leg, s_eoa, occupancy) {
                found = Some(leg);
                break;
            }
        }
        let Some(leg) = found else { return false };
        self.stats.platform_switches += 1;
        self.switch_way(train, leg);
        true
    }

    /// `other_platform` for a stop the train passes on its way.
    fn other_platform_to_pass(&mut self, train: &mut Train, key: StopKey, old: &Leg, s_eoa: f64, occupancy: &Occupancy) -> bool {
        let (now, alts) = (train.stop_at(key).platform.clone(), train.stop_at(key).alt_platforms.clone());
        let trip = train.chain[key.trip].clone();
        let onward = StopSpec { platform: Some(old.platform.clone()), alts: vec![], any_platform: true, direction: Some(old.direction), ..self.spec_of(train, old.stop) };
        let at = trip.real[key.real];
        for alt in alts.iter().filter(|&p| Some(p) != now.as_ref()) {
            // the train's own timetable gets it, as the game's (Timetable.modifyPlatform); only a
            // way over this one counts, not over the next alternative
            let mut changed = (*trip).clone();
            changed.stops[at].platform = Some(alt.clone());
            changed.stops[at].alt_platforms.clear();
            train.chain[key.trip] = Arc::new(changed);
            if let Some(leg) = self.plan_leg_to(train, &onward, false, None).filter(|l| l.vias.iter().any(|v| v.0 == key)) {
                if self.would_get_clearance(train, &leg, s_eoa, occupancy) {
                    self.stats.platform_switches += 1;
                    self.switch_way(train, leg);
                    Arc::make_mut(&mut train.chain[key.trip]).stops[at].alt_platforms = alts.clone();
                    let d = self.platform_message(train, key, alt);
                    self.emit(msg::TRAIN_PLATFORM, d);
                    train.platforms.retain(|p| p.0 != key);
                    train.platforms.push((key, alt.clone()));
                    return true;
                }
            }
        }
        train.chain[key.trip] = trip;
        false
    }

    /// ControlCenterTrip.updateDetour: a train that waits at a signal with a detour, on its way
    /// to a stop, takes that once it is free all the way to the platform.
    fn take_detour(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) {
        if self.data.detours.is_empty() || train.state != State::Running || now < train.detour_at {
            return;
        }
        let Some(waited) = Self::waited(train, now) else { return };
        let (s_eoa, to_stop) = (train.eoa - train.odo, train.target.unwrap_or(0.0));
        if !train.eoa_is_signal || s_eoa >= to_stop {
            return;
        }
        let along = self.signals_along(train, s_eoa - 0.5, to_stop);
        let name = |x: &(f64, usize, bool)| self.map.signals[x.1].name.as_deref();
        let Some(signal) = along.iter().find(|x| x.2 && x.0 <= s_eoa + 0.5 && self.ends_section_of(train, x.0, x.1)).and_then(name) else { return };
        let on_it = |d: &Detour| along.iter().any(|x| name(x) == Some(d.via[0].as_str()));
        let detours: Vec<Detour> = self.data.detours.iter().filter(|d| d.signal == signal && d.wait_time <= waited && !on_it(d)).cloned().collect();
        for detour in detours {
            train.detour_at = now + DETOUR_RETRY / 60.0;
            if let Some(leg) = self.detour_leg(train, &detour, s_eoa, occupancy) {
                self.stats.detours += 1;
                self.switch_way(train, leg);
                return;
            }
        }
    }

    /// The way over a detour from the end of authority to the platform the train runs to, if
    /// it is free (ControlCenterTrip._tryDetour).
    fn detour_leg(&mut self, train: &mut Train, detour: &Detour, s_eoa: f64, occupancy: &Occupancy) -> Option<Leg> {
        let old = train.leg.clone()?;
        let (mut at, mut via) = (self.pos_at(train, s_eoa)?, Vec::new());
        for marker in &detour.via {
            at = self.positions_of(marker).into_iter().find(|&pos| self.router.path(at, pos).is_some())?;
            via.push(at.0);
        }
        let station = train.stop_at(old.stop).station.clone();
        let spec = StopSpec { station, platform: Some(old.platform), alts: vec![], any_platform: true, via, direction: None, key: old.stop };
        let leg = self.plan_leg_to(train, &spec, false, None)?;
        if !spec.via.iter().all(|seg| leg.segments.contains(seg)) || self.common_way(train, &leg) < s_eoa - 0.01 {
            return None;
        }
        let route = std::mem::replace(&mut train.route, leg.segments.to_vec());
        let pieces = self.pieces_between(train, s_eoa, leg.length);
        let free = self.is_free(train, &pieces, occupancy) && self.lock_conflict(train.id, &pieces, &[]).is_none();
        let allowed = free && self.way_allowed(train, s_eoa, leg.length);
        train.route = route;
        allowed.then_some(leg)
    }

    /// InterlockingManager.isPathAllowed: each signal between two route distances has a route
    /// that fits the way, but the last one of the way.
    fn way_allowed(&self, train: &Train, a: f64, b: f64) -> bool {
        let along: Vec<usize> = self
            .signals_along(train, a - 0.5, b)
            .into_iter()
            .map(|x| x.1)
            .filter(|&i| self.map.signals[i].main || clearance::is_marker(self.map.signals[i].cls.as_deref()))
            .collect();
        let names: Vec<&str> = along.iter().map(|&i| self.map.signals[i].name.as_deref().unwrap_or("")).collect();
        let last = along.len().saturating_sub(1);
        (0..last).all(|k| !(k + 1..last).any(|j| self.ends_section(along[j])) || self.clearance.allows(names[k], &names[k + 1..]))
    }

    /// How far a new way runs as the train's own one, m ahead.
    fn common_way(&self, train: &Train, leg: &Leg) -> f64 {
        let same = train.route.iter().zip(leg.segments.iter()).take_while(|(a, b)| a == b);
        same.map(|(a, _)| self.router.length(*a)).sum::<f64>() - train.front.1
    }

    /// Run over another way to the stop, or out of it while the train stands there.
    fn switch_way(&mut self, train: &mut Train, leg: Leg) {
        let to_stop = train.target.unwrap_or(0.0);
        self.drop_ahead(train, to_stop);
        // keep the authority already granted only if the new path starts the same way
        let s_eoa = train.eoa - train.odo;
        let prefix = self.common_way(train, &leg);
        if prefix < s_eoa {
            let odo = train.odo;
            train.reserved.retain(|p| p.3 <= odo + prefix);
            train.locks.retain(|l| l.1 <= odo + prefix);
            train.eoa = train.odo + prefix.max(0.0);
            train.eoa_is_signal = false;
        }
        train.take_path(&leg);
        if train.state == State::Dwell {
            train.next_leg = Some(leg);
        } else {
            train.leg = Some(leg);
        }
        self.recheck_routes(train, prefix.max(0.0));
    }

    /// Would the next block on this path from the end of authority get clearance now
    /// (ControlCenter.predictClearance)? Not if the path leaves the current one before.
    fn would_get_clearance(&mut self, train: &mut Train, leg: &Leg, s_eoa: f64, occupancy: &Occupancy) -> bool {
        if self.common_way(train, leg) < s_eoa - 0.01 {
            return false;
        }
        let ahead = std::mem::take(&mut train.ahead);
        let saved = (std::mem::replace(&mut train.route, leg.segments.to_vec()), train.target.replace(leg.length), train.waiting_for);
        let ok = (|| {
            let (s_end, _) = self.next_boundary(train, s_eoa);
            if s_end <= s_eoa + 0.5 {
                return false;
            }
            let plain: Vec<Piece> = self.pieces_along(train, s_eoa, s_end).iter().map(|&(s, lo, hi, _)| (s, lo, hi)).collect();
            if conflicts(&plain, occupancy, Some(train.id)).is_some() {
                return false;
            }
            let extra: Vec<Lock> = self.block_locks(train, s_eoa, s_end).into_iter().map(|l| l.0).collect();
            self.lock_conflict(train.id, &plain, &extra).is_none() && self.clearance_denied(train, s_eoa, s_end, &plain, occupancy).is_none()
        })();
        (train.route, train.target, train.waiting_for) = saved;
        train.ahead = ahead;
        ok
    }

    /// The path changed after `prefix` metres: routes beyond go, routes before that no
    /// longer fit the new path are set again with the fitting route.
    fn recheck_routes(&mut self, train: &mut Train, prefix: f64) {
        let mut redo: Vec<(RouteEntry, usize, usize)> = Vec::new();
        let map = self.map.clone();
        let routes = std::mem::take(&mut train.signal_routes);
        for e in routes {
            let keep = e.odo <= train.odo || {
                if e.odo - train.odo > prefix {
                    false
                } else {
                    let pos = train.route.iter().position(|&s| s == e.segment);
                    let sig = map.signal_index.get(&e.signal).copied();
                    let index = match (pos, sig) {
                        (Some(p), Some(si)) => {
                            self.match_route(si, &train.route[p..], Self::shunts_to(train, e.odo - train.odo)).map(|m| m.0)
                        }
                        _ => None,
                    };
                    if index == Some(e.route) {
                        true
                    } else {
                        if let (Some(index), Some(si)) = (index, sig) {
                            redo.push((e.clone(), index, si));
                        }
                        false
                    }
                }
            };
            if keep {
                train.signal_routes.push(e);
            } else {
                self.stats.routes_cancelled += 1;
                train.held.retain(|h| (h.signal_odo - e.odo).abs() > 0.5);
                self.notify_route_cancel(train, &e);
            }
        }
        self.physical_occupancy(train);
        for (e, index, si) in redo {
            self.switches.set_path(&map.signals[si].routes[index - 1].segments);
            self.hold_route(train, si, index, e.odo);
            let mut entry = RouteEntry {
                aspect: self.choose_aspect(train, si, index, e.odo, train.eoa - train.odo, &e.came_from),
                choose_at: self.choose_at(si),
                route: index,
                target: map.signals[si].routes[index - 1].target.clone().unwrap_or_default(),
                tt: self.timetable_limit(train, e.odo - train.odo),
                on_sight: self.on_sight(train, e.odo - train.odo, si),
                clear_at: self.chained_clear_at(train), // a new route section on the clients
                ..e
            };
            let i = train.route.iter().position(|&s| s == entry.segment).unwrap_or(0);
            let path = self.path_signals(train, i, map.signals[si].distance, train.eoa - train.odo);
            self.route_speed(&mut entry, si, &path);
            self.stats.routes_set += 1;
            self.notify_route_set(train, &entry);
            train.signal_routes.push(entry);
        }
    }

    // -- player trains -------------------------------------------------------------------

    /// A player wants to drive a train. Returns (ok, reason).
    pub fn take_over(&mut self, train_id: u16, player_id: u16) -> (bool, String) {
        let Some(t) = self.trains.get(&train_id) else { return (false, "no such train".into()) };
        if t.driver.is_some() {
            return (false, "already driven by another player".into());
        }
        if self.trains.values().any(|t| t.driver == Some(player_id)) {
            return (false, "you already drive a train".into());
        }
        let mut train = self.trains.remove(&train_id).unwrap();
        let result = if train.is_hidden() {
            (false, "only the AI drives this train".to_string())
        } else if train.state != State::Dwell || train.moving_up.is_some() || train.exit_behind.is_some() {
            (false, "the train must stand at a stop".to_string())
        } else {
            train.driver = Some(player_id);
            train.report = None;
            train.report_new = false;
            train.player_still = 0.0;
            train.start_idle();
            train.turning = (train.cab_rear_leads != train.rear_leads).then_some(0.0);
            (train.stray, train.stray_for) = (0.0, None);
            train.furthest = train.odo;
            (train.room_odo, train.room_back) = (f64::INFINITY, PLAYER_BACK);
            train.passed_end = None;
            train.player_doors = train.doors == Doors::Open;
            self.stats.taken_over += 1;
            self.log.push(format!("{}: train {} ({}) taken over by player {}", self.clock, train.id, train.describe(), player_id));
            (true, String::new())
        };
        self.trains.insert(train_id, train);
        result
    }

    /// The AI drives the train again (player_id: only if that player drives it).
    pub fn hand_back(&mut self, train_id: u16, player_id: Option<u16>) -> bool {
        let Some(mut train) = self.trains.remove(&train_id) else { return false };
        if train.driver.is_none() || (player_id.is_some() && train.driver != player_id) {
            self.trains.insert(train_id, train);
            return false;
        }
        train.driver = None;
        train.report = None;
        train.turning = None;
        self.stats.handed_back += 1;
        self.log.push(format!("{}: train {} ({}) handed back to the AI", self.clock, train.id, train.describe()));
        if train.parked {
            self.remove(&mut train, RemoveReason::Finished);
            return true;
        } else if train.state == State::Running && train.speed < 0.05 && train.exit_behind.is_none() && self.is_at_stop(&train) {
            let now = self.clock.minutes;
            self.arrive(&mut train, now); // stopped at the platform: dwell there
        } else if train.state == State::Dwell {
            train.turn_pending = !train.drives_on() && self.needs_turn(&train);
            if !train.turn_pending && train.cab_rear_leads != train.rear_leads && train.exit_behind.is_none() {
                Self::change_cab(&mut train, self.clock.minutes); // the player had not changed ends yet
            }
        }
        self.trains.insert(train_id, train);
        true
    }

    pub fn player_left(&mut self, player_id: u16) -> Vec<u16> {
        let ids: Vec<u16> = self.trains.values().filter(|t| t.driver == Some(player_id)).map(|t| t.id).collect();
        for &id in &ids {
            self.hand_back(id, None);
        }
        ids
    }

    pub fn player_report(&mut self, train_id: u16, player_id: u16, segment: SegId, distance: f64, speed: f64, doors: bool) -> bool {
        let Some(train) = self.trains.get_mut(&train_id) else { return false };
        if train.driver != Some(player_id) {
            return false;
        }
        train.report = Some(Report { segment, distance, speed: speed.max(0.0), doors });
        train.report_new = true;
        // the end the player drives from: the track looks the way the train does, or the other way
        let on_way = |seg: SegId| train.route.contains(&seg) || train.trail.contains(&seg);
        if on_way(segment) {
            train.cab_rear_leads = train.rear_leads;
        } else if self.router.reverse(segment).is_some_and(on_way) {
            train.cab_rear_leads = !train.rear_leads;
        }
        true
    }

    /// Is (segment, distance) on the way of this train, ahead of it or a little behind, and not
    /// in another train?
    pub fn is_near_route(&self, train_id: u16, segment: SegId, distance: f64) -> bool {
        self.trains.get(&train_id).is_some_and(|t| match self.route_distance(t, segment, distance) {
            // the train ahead may have moved on since the last tick
            Some(ds) if ds > 0.0 => t.odo + ds <= t.room_odo + PLAYER_BACK,
            Some(_) if self.distance_behind(t, segment, distance).is_none() => true,
            _ => self.distance_behind(t, segment, distance).is_some_and(|d| d <= t.room_back.max(PLAYER_BACK)),
        })
    }

    /// Looks for the trains next to a player's (`room_odo`, `room_back`): it can't be driven
    /// into them, whatever its driver's game reports. The furthest it may move back is
    /// PLAYER_BACK_MAX in all, not each time.
    fn look_around(&mut self, train: &mut Train) {
        if !self.keep_apart {
            (train.room_odo, train.room_back) = (f64::INFINITY, PLAYER_BACK_MAX.max(train.short));
            return;
        }
        self.physical_occupancy(train);
        let physical = self.physical.take().unwrap();
        // the other trains on a segment, in its own direction
        let others = |seg: SegId| {
            let (canonical, length) = (self.router.canonical(seg, 0.0).0, self.router.length(seg));
            let list = physical.get(&canonical).map_or(&[][..], |v| v.as_slice());
            list.iter().filter(|p| p.2 != train.id).map(move |&(lo, hi, _)| if canonical == seg { (lo, hi) } else { (length - hi, length - lo) })
        };
        let mut ahead = f64::INFINITY;
        let mut s = -train.front.1;
        for &seg in &train.route {
            if s > BODY_LOOK || ahead.is_finite() {
                break;
            }
            let near = others(seg).filter(|&(lo, hi)| s + hi > 0.0 && s + lo > -BODY_INSIDE).map(|(lo, _)| s + lo);
            ahead = near.fold(ahead, f64::min);
            s += self.router.length(seg);
        }
        let mut back = (PLAYER_BACK_MAX - (train.furthest - train.odo)).max(train.short); // (up to its stop point in any case)
        let mut s = 0.0; // m behind the front
        for (seg, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length + back) {
            for (olo, ohi) in others(seg).filter(|o| o.0 < hi && o.1 > lo) {
                let gap = s + hi - ohi - train.length;
                if gap > -BODY_INSIDE && olo < hi {
                    back = back.min((gap - BODY_GAP).max(0.0));
                }
            }
            s += hi - lo;
        }
        self.physical = Some(physical);
        train.room_odo = train.odo + (ahead - BODY_GAP).max(0.0);
        train.room_back = back;
    }

    /// A player's game says the train is where it has no way (`off`; it drove `metres` since the
    /// last tick): a warning, then the server takes it back. The others see it stand where it
    /// was, and its routes would block the line for good.
    fn watch_stray(&mut self, train: &mut Train, off: bool, metres: f64, real: f64) {
        let limit = self.wrong_way_take_back;
        if limit <= 0.0 || train.report_new && !off {
            (train.stray, train.stray_for) = (0.0, None);
            return;
        }
        if let Some(s) = train.stray_for {
            train.stray_for = Some(s + real);
            if s < limit && s + real >= limit {
                self.offences.push((train.driver.unwrap_or(0), train.id, Offence::Lost));
            }
        } else if off {
            train.stray += metres;
            if train.stray >= STRAY_DISTANCE {
                train.stray_for = Some(0.0);
                self.offences.push((train.driver.unwrap_or(0), train.id, Offence::Astray));
            }
        }
    }

    /// Distance along the train's route from its front to (segment, distance), or None.
    fn route_distance(&self, train: &Train, segment: SegId, distance: f64) -> Option<f64> {
        let mut s = -train.front.1;
        for &seg in &train.route {
            if seg == segment {
                return Some(s + distance);
            }
            s += self.router.length(seg);
        }
        None
    }

    /// How far (segment, distance) lies behind the train's front on the track it came from,
    /// or None.
    fn distance_behind(&self, train: &Train, segment: SegId, distance: f64) -> Option<f64> {
        let mut s = train.front.1;
        for (i, &seg) in train.trail.iter().rev().enumerate() {
            if i > 0 {
                s += self.router.length(seg);
            }
            if seg == segment {
                return Some(s - distance);
            }
            if s > PLAYER_BACK_MAX {
                break;
            }
        }
        None
    }

    /// The first signal within d metres ahead of the train. After moving back by d that is the
    /// one it stood past: its way on starts at this signal again. Also if it had a route from
    /// there: the signal went back to stop when the train passed it, and only shows a new one.
    fn first_signal_within(&self, train: &Train, d: f64) -> Option<f64> {
        let mut s = -train.front.1;
        for &seg in &train.route {
            if s > d {
                break;
            }
            let signals = self.route_signals.get(&seg).map_or(&[][..], |v| v.as_slice());
            if let Some(sd) = signals.iter().map(|x| s + x.0).filter(|&sd| sd > 0.0 && sd <= d).reduce(f64::min) {
                return Some(sd);
            }
            s += self.router.length(seg);
        }
        None
    }

    /// Does moving back by d metres, less than PLAYER_BACK, take the train back before a signal?
    fn back_before_signal(&self, train: &Train, d: f64) -> bool {
        if d < PLAYER_BACK_SIGNAL {
            return false;
        }
        if train.passed_end.is_some_and(|end| end > train.odo - d) {
            return true;
        }
        let (mut at, mut hi, mut left) = (train.trail.len(), train.front.1, d);
        while at > 0 && left > 0.0 {
            at -= 1;
            let seg = train.trail[at];
            let lo = (hi - left).max(0.0);
            if self.route_signals.get(&seg).is_some_and(|v| v.iter().any(|&(x, _)| lo < x && x <= hi)) {
                return true;
            }
            left -= hi - lo;
            if at > 0 {
                hi = self.router.length(train.trail[at - 1]);
            }
        }
        false
    }

    /// The player's train stands d metres further back on the track it came from: its client
    /// put it back before a signal it passed at red (or it rolled back).
    fn move_back(&mut self, train: &mut Train, d: f64) {
        let (mut dist, mut left) = (train.front.1, d);
        while left > dist && train.trail.len() > 1 {
            left -= dist;
            train.trail.pop();
            let seg = *train.trail.last().unwrap();
            train.route.insert(0, seg);
            dist = self.router.length(seg);
        }
        let moved = d - (left - dist).max(0.0);
        train.front = (train.route[0], (dist - left).max(0.0));
        train.odo -= moved;
        if let Some(t) = train.target.as_mut() {
            *t += moved;
        }
        let passed = train.passed_end.take().filter(|&end| end > train.odo);
        let end = passed.into_iter().chain(self.first_signal_within(train, moved).map(|s| train.odo + s)).reduce(f64::min);
        if let Some(end) = end {
            // before the signal again: whatever it got from there on is void, and is given (and
            // sent) again once the way is free
            self.cancel_routes(train, &mut |_, e| e.odo < end - 0.5);
            train.reserved.retain(|p| p.3 <= end + 0.01);
            train.locks.retain(|l| l.1 <= end + 0.01);
            (train.eoa, train.eoa_is_signal) = (end, true);
        }
        train.short = (train.short - moved).max(0.0);
        if train.exit_behind.is_some_and(|exit| train.odo <= exit) {
            train.exit_behind = None; // before the signal it leaves by
            train.waiting_for = None;
            if train.state == State::Dwell {
                self.drop_ahead(train, 0.0); // the way out starts here
                train.stop_odo = train.odo;
            }
        }
        self.stats.player_back += 1;
    }

    fn update_player_train(&mut self, train: &mut Train, dt: f64, now: f64, occupancy: &mut Occupancy) {
        let real = if self.clock.timescale > 0.0 { dt / self.clock.timescale } else { 0.0 };
        let mut off = false;
        if train.report_new {
            let r = train.report.unwrap();
            self.look_around(train);
            let behind = self.distance_behind(train, r.segment, r.distance).or_else(|| self.distance_moved_up(train, r.segment, r.distance));
            let ahead = self.route_distance(train, r.segment, r.distance);
            let room = train.room_odo - train.odo;
            off = match ahead {
                Some(ds) => ds > room + BODY_INSIDE,
                None => behind.is_none(),
            };
            match ahead {
                _ if r.speed <= PLAYER_BACK_SPEED
                    && behind.is_some_and(|d| {
                        d <= train.room_back && ((PLAYER_BACK..=PLAYER_BACK_MAX).contains(&d) || d < PLAYER_BACK && self.back_before_signal(train, d))
                    }) =>
                {
                    self.move_back(train, behind.unwrap());
                }
                None => {
                    if train.state == State::Running && r.speed > 0.5 {
                        self.stats.player_off_route += 1;
                    }
                }
                Some(ds) if ds > 0.01 => {
                    if ds > PLAYER_JUMP {
                        self.stats.player_jumps += 1;
                    }
                    let ds = ds.min(self.route_length(train)).min(room);
                    if ds > 0.01 {
                        self.advance(train, ds);
                        train.furthest = train.furthest.max(train.odo);
                    }
                }
                _ => {}
            }
            // for the others it stands where it was once it is somewhere else
            train.speed = if train.stray_for.is_some() && off { 0.0 } else { r.speed };
            if r.doors != train.player_doors {
                train.player_doors = r.doors;
                train.doors = if r.doors { Doors::Open } else { Doors::Closed };
                if r.doors {
                    self.notify_stop(train);
                } else {
                    self.notify_depart(train);
                }
            }
        }
        let speed = train.report.map_or(train.speed, |r| r.speed);
        self.watch_stray(train, off, speed * real, real);
        train.report_new = false;
        train.player_still = if speed < 0.05 { train.player_still + dt } else { 0.0 };
        self.release_behind(train);
        self.watch_idle(train, dt, now);

        if train.state == State::Running {
            let s_eoa = train.eoa - train.odo;
            if s_eoa < -1.0 && train.eoa_is_signal {
                self.stats.player_spads += 1;
                self.problems.push(format!(
                    "{}: player train {} ({}) passed the end of its authority by {:.0} m",
                    self.clock,
                    train.id,
                    train.describe(),
                    -s_eoa
                ));
                train.passed_end = Some(train.eoa);
                train.eoa = train.odo; // count once; authority goes on from here
            }
            self.plan_ahead(train);
            if self.extend_authority(train, occupancy) || train.eoa - train.odo >= WAIT_NEAR || train.speed >= WAIT_SPEED {
                train.blocked_since = None;
            } else if train.passed_end.is_none() {
                self.maybe_replan(train, now, occupancy); // the game changes its player's way too
            }
            if train.odo > train.stop_odo + PLAYER_LEFT {
                (train.short, train.exit_behind) = (0.0, None); // (gone, with its route or without)
            }
            let to_stop = train.target.unwrap_or(f64::INFINITY);
            if train.player_still >= PLAYER_STOP_STILL && train.exit_behind.is_none() && self.is_at_stop(train) {
                self.arrive(train, now);
            } else if to_stop < -PLAYER_PASSED && train.speed > 0.5 && train.has_way_on() {
                // drove through without stopping: on to the stop after it
                self.arrive(train, now);
                self.leave_with_player(train, now);
            }
        } else if train.state == State::Dwell && !train.parked {
            // the routes out as for any train: the game sets them for its player's train too
            if train.turn_pending && self.player_turns(train, now) {
                self.turn_at_stop(train, now);
            }
            if !train.turn_pending && (train.has_way_on() || train.preclear_at.is_some_and(|p| now >= p)) {
                self.preclear(train, occupancy);
            }
            if train.turn_pending || self.signal_lets_leave(train, now) {
                train.blocked_since = None;
            } else {
                self.replan_at_stop(train, now, occupancy);
            }
            let left = train.has_way_on() && train.speed > 0.5 && train.odo > train.stop_odo + PLAYER_LEFT;
            if left || now >= train.depart_at.max(train.ready_at) && !self.no_way_on(train, now) {
                self.leave_with_player(train, now);
            }
        }
    }

    /// How far a train that stopped short and is to leave the other way moved up since: its driver
    /// is still in the cab it came in with, at (segment, distance).
    fn distance_moved_up(&self, train: &Train, segment: SegId, distance: f64) -> Option<f64> {
        if train.short <= 0.0 || train.cab_rear_leads == train.rear_leads {
            return None;
        }
        let back = self.router.reverse(segment)?;
        let mut s = train.front.1;
        for (i, &seg) in train.trail.iter().rev().enumerate() {
            if i > 0 {
                s += self.router.length(seg);
            }
            if seg == back {
                return Some(s - (self.router.length(segment) - distance) - train.length).filter(|d| *d > -PLAYER_BACK);
            }
        }
        None
    }

    /// Is it time to route a player's train the other way? At once, unless it stopped short: then
    /// it has a moment to move up, before the way out is given. If it stands past the signal it
    /// leaves by, or far from its stop point (in a long siding, where it may only wait at a signal),
    /// not before its player changes ends or it is due.
    fn player_turns(&self, train: &Train, now: f64) -> bool {
        // (at the last stop of a trip the next one starts first, and has its own departure)
        let due = train.stop_index + 1 < train.n_real() && now >= train.depart_at.max(train.ready_at);
        if train.cab_rear_leads != train.rear_leads || due {
            return true;
        }
        let short = train.stop_odo - train.odo;
        if short > PLAYER_STOP_TOLERANCE || self.exit_passed(train, short).is_some() {
            return false;
        }
        (now - train.stopped_since.unwrap_or(now)) * 60.0 >= TURN_DEACTIVATE || !self.rear_past_signal(train, PLAYER_STOP_TOLERANCE)
    }

    /// May a player's train drive on: its departure time is past, and the signals let it go to
    /// its next stop or at least as far as the game looks for one at a departure?
    fn may_go(&self, train: &Train, now: f64) -> bool {
        if train.state != State::Running {
            return false;
        }
        if train.exit_behind.is_some() {
            return true; // only its player keeps it from getting its way out
        }
        let shown = train.signal_routes.iter().filter(|e| e.odo > train.odo && now < e.clear_at).map(|e| e.odo);
        let room = shown.fold(train.eoa, f64::min) - train.odo;
        room > DEPARTURE_SIGNAL_RANGE || train.target.is_some_and(|t| t > PLAYER_STOP_TOLERANCE && room >= t - 0.5)
    }

    /// A player whose train doesn't get on although it may go: first a warning, then the
    /// player's game lets its AI drive. If that doesn't help either, the server should take the
    /// train back. Creeping is no way out: the time starts anew only IDLE_PROGRESS further on.
    ///
    /// Who changes ends has the time for the walk first, and all of the time again once in the
    /// other cab. That counts once for every time the train turns, not for each change of cabs.
    fn watch_idle(&mut self, train: &mut Train, dt: f64, now: f64) {
        let (limit, timescale) = (self.idle_takeover, self.clock.timescale);
        if limit <= 0.0 || timescale <= 0.0 {
            train.start_idle();
            return;
        }
        let real = dt / timescale;
        let walk = train.length / WALK_SPEED;
        if let Some(s) = train.turning {
            if train.cab_rear_leads == train.rear_leads {
                train.turning = None;
                train.start_idle();
            } else if s < TURN_TIME + walk {
                train.turning = Some(s + real);
                train.start_idle();
                return;
            }
        }
        if !self.may_go(train, now) || train.odo >= train.idle_odo + IDLE_PROGRESS {
            train.start_idle();
            return;
        }
        train.idle_odo = train.idle_odo.min(train.odo); // put back
        let moved = train.odo - std::mem::replace(&mut train.idle_seen, train.odo);
        if moved >= IDLE_SPEED * real {
            return; // on its way: neither longer nor from the start again
        }
        let driver = train.driver.unwrap_or(0);
        if let Some(s) = train.relieved {
            // the AI changes ends too, if it has to
            let grace = self.idle_take_back + if train.cab_rear_leads != train.rear_leads { walk + TURN_DEACTIVATE + TURN_ACTIVATE } else { 0.0 };
            train.relieved = Some(s + real);
            if self.idle_take_back > 0.0 && s < grace && s + real >= grace {
                self.offences.push((driver, train.id, Offence::Stalled));
            }
            return;
        }
        let before = train.idle;
        train.idle += real;
        let warn_at = limit - IDLE_WARNING.min(limit / 2.0);
        let left = if train.idle >= limit {
            train.relieved = Some(0.0);
            self.stats.player_idle += 1;
            self.offences.push((driver, train.id, Offence::Idle));
            0.0
        } else if before < warn_at && train.idle >= warn_at {
            limit - warn_at
        } else {
            return;
        };
        let message = Data::new().with("trainId", train.id).with("seconds", left.round() as i64);
        self.notices.push((driver, msg::PLAYER_IDLE, message));
    }

    /// A player's train leaves its stop: towards the next one, or for its next trip from here.
    fn leave_with_player(&mut self, train: &mut Train, now: f64) {
        train.delay = now - train.depart_at;
        self.depart(train);
        if !train.parked && train.state != State::Done {
            self.notify_stop(train); // clients: the next stop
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

    // -- doors and passengers ------------------------------------------------------------

    /// Percent boarding at the current stop.
    fn boarding(&self, train: &mut Train) -> f64 {
        passenger_coeff(self.clock.minute_of_day()) * BOARD_MAX * train.rng.gen_range(0.5..1.5)
    }

    fn open_doors(&mut self, train: &mut Train, leaving: bool) {
        if leaving {
            let share = if !train.carries_on() { 1.0 } else { train.rng.gen_range(LEAVE_SHARE.0..LEAVE_SHARE.1) };
            train.load = (train.load * (1.0 - share)).max(0.0);
        }
        train.doors = Doors::Open;
        self.notify_stop(train);
    }

    fn close_doors(&mut self, train: &mut Train, now: f64) {
        // at the end of a trip nobody boards: the next one takes on its passengers itself
        if train.carries_on() {
            let b = self.boarding(train);
            train.load = (train.load + b).min(100.0);
        }
        train.doors = Doors::Closing;
        train.closing_until = now + train.door_time / 60.0;
        self.notify_depart(train);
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

enum NextStop {
    End,
    Same,
    Next,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Routes are set as the game sets them: one after the other, each when the one before
    /// shows, and a signal with an approach distance only once the train is that close.
    #[test]
    fn routes_wait_for_the_game_rules() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut seen: HashSet<(u16, String, i64)> = HashSet::new();
        let (mut checked, mut chained) = (0, 0);
        for _ in 0..(15 * 60 * 4) {
            let before: HashMap<u16, (f64, f64, State)> = tr.trains.values().map(|t| (t.id, (t.odo, t.speed, t.state))).collect();
            tr.clock.advance(0.25);
            tr.update(0.25);
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                let Some(&(odo, speed, state)) = before.get(&t.id) else { continue };
                let new: Vec<&RouteEntry> = t.signal_routes.iter().filter(|e| seen.insert((t.id, e.signal.clone(), e.odo.round() as i64))).collect();
                for e in &new {
                    let sig = tr.map.signal_index[&e.signal];
                    let name = tr.map.signals[sig].name.clone().unwrap_or_default();
                    if let Some(approach) = tr.clearance.max_approach(&name).filter(|_| state == State::Running) {
                        let d = e.odo - odo;
                        // the route out of the platform the train runs into comes earlier
                        let entered = t.target.is_some_and(|stop| {
                            stop < d && tr.route_signals_between(t, odo - t.odo, stop) == 0 && tr.route_signals_between(t, stop + 0.5, e.odo - t.odo - 0.5) == 0
                        });
                        if entered {
                            continue;
                        }
                        assert!(d <= approach + speed * (tr.clearance.routing_time[sig] + 1.0) + 1.0, "train {} {name}: route set {d:.0} m ahead", t.id);
                        checked += 1;
                    }
                    // shown after the routing time, not before the train's previous route
                    let routing = tr.clearance.routing_time[sig] / 60.0;
                    assert!(e.clear_at >= now + routing - 1e-9, "train {} {name}: shown too soon", t.id);
                    let earlier = t.signal_routes.iter().filter(|o| o.odo < e.odo - 0.5).map(|o| o.clear_at).fold(f64::MIN, f64::max);
                    assert!(e.clear_at >= earlier - 1e-9, "train {} {name}: shown before the route behind it", t.id);
                    chained += 1;
                }
            }
        }
        assert!(checked > 20 && chained > 500, "{checked} {chained}");
        assert!(tr.stats.route_waits.get("approachDistance").is_some_and(|&n| n > 0), "{:?}", tr.stats.route_waits);
    }

    /// ControlCenterTrip.allowsClearanceForSection: routes are set at most 4 minutes ahead (or what
    /// the stop says), those of self-block signals however far, also behind the next stops.
    #[test]
    fn self_block_signals_do_not_wait_for_the_eta() {
        for name in ["Berlin", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(mut tr) = city(name, 7.0 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            let mut seen: HashSet<(u16, String, i64)> = HashSet::new();
            let (mut early, mut others) = (0, 0);
            for step in 0..(10 * 60 * 2) {
                tr.clock.advance(0.5);
                tr.update(0.5);
                for t in tr.trains.values() {
                    let next = tr.signals_along(t, (t.eoa - t.odo - 0.5).max(0.0), f64::MAX).into_iter().find(|x| x.2 && !tr.map.signals[x.1].routes.is_empty());
                    assert!(t.waiting_for != Some("ETA") || next.is_none_or(|x| !tr.map.signals[x.1].auto_block), "{name}: train {} waits for the ETA", t.id);
                    for e in &t.signal_routes {
                        if !seen.insert((t.id, e.signal.clone(), e.odo.round() as i64)) || step < 120 || e.odo <= t.odo {
                            continue;
                        }
                        let sig = tr.map.signal_index[&e.signal];
                        let eta = tr.eta(t, e.odo - t.odo);
                        if tr.map.signals[sig].auto_block {
                            early += (eta > clearance::ROUTE_SETTING_MAX_ETA && tr.stop_before(t, e.odo - t.odo).is_some()) as i32;
                        } else {
                            let max = t.stop_points().iter().filter_map(|p| t.stop_at(p.key).route_setting_max_eta).fold(clearance::ROUTE_SETTING_MAX_ETA, f64::max);
                            assert!(eta <= max + 0.1, "{name}: train {} {}: route set {eta:.1} min ahead", t.id, e.signal);
                            others += 1;
                        }
                    }
                }
            }
            // Gesamt: another signal with the limit comes before them each time
            assert!((early > 0 || name != "Berlin") && others > 100, "{name}: {early} {others}");
        }
    }

    /// The server's ways between the stops are the ones the game's directions give
    /// (Timetable.getInitialDirection), for every trip of the week.
    #[test]
    fn trips_run_in_the_directions_of_the_game() {
        for name in ["Berlin", "Hamburg", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(mut tr) = city(name, 10.0 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            tr.ensure_days();
            let mut train = tr.pending.remove(0);
            (train.length, train.trip_index) = (100.0, 0);
            let mut ids: Vec<i64> = tr.data.day_plans.values().flatten().copied().collect();
            ids.sort();
            let (mut seen, mut legs, mut no_way) = (HashSet::new(), 0, HashSet::new());
            for id in ids {
                let trip = tr.data.timetables[&id].clone();
                let pattern: Vec<_> = trip.stops.iter().map(|s| (s.station.clone(), s.platform.clone(), s.direction, s.turn_around)).collect();
                if trip.real.len() < 2 || !seen.insert(pattern) {
                    continue;
                }
                let directions = tr.stop_directions(&trip).expect("the game's rule has a direction");
                train.chain = vec![trip.clone()];
                for i in 0..trip.real.len() - 1 {
                    let (from, to) = (trip.real[i], trip.real[i + 1]);
                    let stop = &trip.stops[from];
                    let front = tr.router.stop_position(&stop.station, stop.platform.as_deref().unwrap(), directions[from], Some(100.0)).unwrap();
                    train.stop_index = i;
                    train.front = front;
                    train.trail = tr.router.trail_behind(front, 100.0);
                    let spec = tr.spec_of(&train, StopKey { trip: 0, real: i + 1 });
                    let here = StopKey { trip: 0, real: i };
                    train.leg = Some(Leg { segments: Arc::new(vec![front.0]), length: 0.0, stop: here, reverse_first: false, platform: String::new(), direction: 1, vias: vec![], stranded: false });
                    let Some(leg) = tr.plan_leg_to(&train, &spec, true, None) else {
                        no_way.insert(format!("{}/{}", stop.station, stop.platform.as_deref().unwrap()));
                        continue;
                    };
                    assert_eq!((leg.reverse_first, leg.direction), (stop.turn_around, directions[to]), "{} -> {}", stop.station, spec.station);
                    legs += 1;
                }
            }
            assert!(legs > 100, "{legs}");
            // Bsa/43: too short for this train. BA/1: see trains_turn_where_the_timetable_says
            no_way.retain(|s| name != "Hamburg" || !["Bsa/43", "BA/1"].contains(&s.as_str()));
            assert!(no_way.is_empty(), "{name}: {no_way:?}");
        }
    }

    /// Hamburg, 17:25: the timetable turns the train at BT/1, on the way to LU/1. The game follows
    /// it, 48 km the other way round to BA/1. From there no way leads on in that direction, so it
    /// stays there (until it counts as stuck, which only the server has).
    #[test]
    fn trains_turn_where_the_timetable_says() {
        let Some(mut tr) = city("Hamburg", 1040.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let turns_at_bt = |t: &&Arc<Timetable>| t.departure_time == 1045.0 && t.stops.iter().any(|s| s.station == "BT" && s.platform.as_deref() == Some("1") && s.turn_around);
        let Some(trip) = tr.data.timetables.values().find(turns_at_bt).cloned() else {
            println!("SKIP: no such trip any more");
            return;
        };
        let id = tr.run_only(vec![trip.clone()], 0, 0);
        let (mut stood, mut turned_at, mut passed) = (vec![], vec![], vec![]);
        let (mut metres, mut gone_at, mut arrived_at) = (0.0, None, 0.0);
        for _ in 0..(4 * 60 * 60 * 2) {
            let before = tr.trains.get(&id).map(|t| (t.rear_leads, t.vias.clone(), t.stop().map(|s| s.station.clone())));
            tr.clock.advance(0.5);
            tr.update(0.5);
            let now = tr.clock.minutes;
            let Some(t) = tr.trains.get(&id) else {
                if before.is_some() {
                    gone_at = Some(now);
                    break;
                }
                continue;
            };
            metres = t.odo;
            let at = t.stop().unwrap().station.clone();
            if t.state == State::Dwell && stood.last() != Some(&at) {
                stood.push(at.clone());
                arrived_at = now;
            }
            if let Some((rear_leads, vias, _)) = before {
                if rear_leads != t.rear_leads {
                    turned_at.push(at.clone());
                    assert!(t.state == State::Dwell, "it turns while it stands");
                }
                passed.extend(vias.iter().filter(|v| !t.vias.contains(v)).map(|v| t.stop_at(v.0).station.clone()));
            }
        }
        println!("stood at {stood:?}, turned at {turned_at:?}, passed {passed:?}, {metres:.0} m");
        assert_eq!(stood, ["BT", "CS_BT", "BT", "BA"]);
        assert_eq!(turned_at, ["CS_BT", "BT"], "it appears turned");
        assert_eq!(passed, ["LU", "DE"]);
        assert!((47_000.0..50_000.0).contains(&metres), "{metres}");
        let stayed = (gone_at.expect("removed") - arrived_at) * 60.0;
        assert!((stayed - STUCK_LIMIT).abs() < 30.0, "{stayed}");
        assert_eq!((tr.stats.unroutable, tr.stats.removed_stuck), (0, 1));
    }

    /// The timetable's waypoints lead a train over the regular track where another one is
    /// shorter: into Hermannplatz from Schönleinstraße a siding, by 4 m.
    #[test]
    fn trains_run_over_the_waypoints_of_their_timetable() {
        for (name, stops) in [
            ("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", vec![("ST", "1", "Hpo", "1", 99), ("Hpo", "2", "ST", "2", 127)]),
            ("Berlin", vec![("WA", "1", "S", "1", 615)]),
            ("Hamburg", vec![("HA", "2", "BK", "4", 672)]),
        ] {
            let Some(mut tr) = city(name, 10.0 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            tr.ensure_days();
            let mut train = tr.pending.remove(0);
            (train.length, train.trip_index) = (100.0, 0);
            for (from, from_platform, to, platform, over) in stops {
                let at = |s: &Stop, station: &str, platform: &str| s.station == station && s.platform.as_deref() == Some(platform);
                let (trip, i) = tr
                    .data
                    .timetables
                    .values()
                    .find_map(|t| {
                        let i = (1..t.real.len()).find(|&i| at(&t.stops[t.real[i - 1]], from, from_platform) && at(&t.stops[t.real[i]], to, platform) && !t.stops[t.real[i]].via.is_empty())?;
                        Some((t.clone(), i))
                    })
                    .expect("a trip with a waypoint there");
                train.chain = vec![trip.clone()];
                train.stop_index = i - 1;
                let spec = tr.spec_of(&train, StopKey { trip: 0, real: i });
                let directions = tr.stop_directions(&trip).unwrap();
                let front = tr.router.stop_position(from, from_platform, directions[trip.real[i - 1]], Some(100.0)).unwrap();
                train.front = front;
                train.trail = tr.router.trail_behind(front, 100.0);
                let leg = tr.plan_leg_to(&train, &spec, false, None).unwrap();
                let end = tr.router.stop_position(to, platform, leg.direction, Some(100.0)).unwrap();
                let shortest = tr.router.path(front, end).unwrap();
                println!("{from}/{from_platform} -> {to}/{platform}: {:.1} m, the shortest way {:.1} m, the same: {}", leg.length, shortest.0, shortest.1 == leg.segments);
                assert!(leg.segments.contains(&over), "{to}: {:?}", leg.segments);
                assert!(leg.segments.windows(2).all(|w| tr.map.segments[&w[0]].next.contains(&w[1])));
                let metres: f64 = leg.segments.iter().map(|&s| tr.router.length(s)).sum::<f64>() - front.1 - tr.router.length(end.0) + end.1;
                assert!((metres - leg.length).abs() < 0.01, "{metres} {}", leg.length);
                if to == "Hpo" {
                    assert!(!shortest.1.contains(&over), "the siding is shorter");
                    // from the main track behind the waypoint, and from the siding, there is a way too
                    for (seg, rest) in [(over, vec![over, 97, 52, 54]), (101, vec![101, 97, 52, 54])] {
                        assert_eq!(*tr.router.path_over((seg, 50.0), end, &spec.via).unwrap().1, rest);
                    }
                }
            }
        }
    }

    /// A player's train that waits because its platform is taken runs to another one as an AI
    /// train does, and the clients are told which.
    #[test]
    fn players_get_another_platform_too() {
        let start = || city("Berlin", 7.0 * 60.0);
        let Some(mut tr) = start() else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.25);
            tr.update(0.25);
        };
        let told = |tr: &mut Traffic| -> Vec<Data> { std::mem::take(&mut tr.events).into_iter().filter(|e| e.0 == msg::TRAIN_PLATFORM).map(|e| e.1).collect() };
        // an AI train: when it switches, and where to
        let mut found = None;
        for n in 0..(40 * 60 * 4) {
            let before = tr.stats.platform_switches;
            let waiting: Vec<(u16, State)> = tr.trains.values().filter(|t| t.blocked_since.is_some()).map(|t| (t.id, t.state)).collect();
            step(&mut tr);
            let messages = told(&mut tr);
            if tr.stats.platform_switches != before + 1 {
                continue;
            }
            for d in &messages {
                let id = d.int("trainId") as u16;
                let Some(&(_, state)) = waiting.iter().find(|w| w.0 == id) else { continue };
                let t = &tr.trains[&id];
                let leg = if state == State::Dwell { &t.next_leg } else { &t.leg }.clone().unwrap();
                let trip = &t.chain[leg.stop.trip];
                assert_eq!((d.str("platform"), d.str("tripKey")), (leg.platform.as_str(), trip.game_key().as_str()));
                let stop = &trip.stops[d.int("stopIndex") as usize - 1];
                assert!(stop.station == t.stop_at(leg.stop).station && stop.platform.as_ref() != Some(&leg.platform) && stop.alt_platforms.contains(&leg.platform));
                assert!(tr.platform_messages(t).iter().any(|m| m.str("platform") == leg.platform && m.int("stopIndex") == d.int("stopIndex")), "for a client that joins");
                found = Some((n, id, leg.platform));
                break;
            }
            if found.is_some() {
                break;
            }
        }
        println!("{found:?}");
        let (n, id, platform) = found.expect("no train switched");
        // the same again with a player who took the train over a little before
        let mut tr = start().unwrap();
        for _ in 0..n - 4 * 4 {
            step(&mut tr);
        }
        let t = tr.trains.get_mut(&id).unwrap();
        t.driver = Some(1);
        assert!(t.speed < WAIT_SPEED, "{}", t.speed);
        told(&mut tr);
        let mut messages = Vec::new();
        for _ in 0..(25 * 4) {
            step(&mut tr);
            messages.extend(told(&mut tr).into_iter().filter(|d| d.int("trainId") as u16 == id));
            if !messages.is_empty() {
                break;
            }
        }
        assert!(messages.iter().any(|d| d.str("platform") == platform), "train {id}: {messages:?}, not {platform}");
        let t = &tr.trains[&id];
        assert!(t.driver == Some(1) && t.leg.iter().chain(&t.next_leg).any(|l| l.platform == platform));
    }

    /// A train that waits at a signal because its regular track stays blocked takes the
    /// interlocking's detour after 10 s, if that is free: into Hermannplatz over the siding.
    #[test]
    fn trains_take_a_detour_when_their_track_is_blocked() {
        for player in [false, true] {
            let Some(mut tr) = city("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 10.0 * 60.0) else {
                println!("SKIP: no data of Gesamt");
                return;
            };
            let step = |tr: &mut Traffic| {
                tr.clock.advance(0.25);
                tr.update(0.25);
            };
            let at_n1 = |tr: &Traffic, t: &Train| t.signal_routes.iter().find(|e| tr.map.signals[tr.map.signal_index[&e.signal]].name.as_deref() == Some("Hpo#N1")).cloned();
            let into = |t: &Train| t.state == State::Running && t.leg.as_ref().is_some_and(|l| l.platform == "1" && l.segments.contains(&99)) && t.stop().is_some_and(|s| s.station == "Hpo");
            let mut id = None;
            for _ in 0..(30 * 60 * 4) {
                step(&mut tr);
                id = tr.trains.values().find(|t| into(t) && at_n1(&tr, t).is_none()).map(|t| t.id);
                if id.is_some() {
                    break;
                }
            }
            let id = id.expect("a train into Hermannplatz");
            // trains that stand on the main track, and for the player's train in the siding too
            let block = |tr: &mut Traffic, id: u16, front: Pos| {
                let mut t = tr.pending.remove(tr.pending.len() - 1);
                (t.id, t.length, t.front, t.trail, t.route) = (id, 40.0, front, vec![front.0], vec![front.0]);
                (t.state, t.parked, t.driver) = (State::Dwell, true, Some(id));
                tr.trains.insert(id, t);
            };
            block(&mut tr, 9001, (87, 55.0));
            if player {
                block(&mut tr, 9002, (103, 45.0));
            }
            let mut stands = None;
            for _ in 0..(5 * 60 * 4) {
                step(&mut tr);
                let t = &tr.trains[&id];
                if t.blocked_since.is_some() && t.speed == 0.0 {
                    stands = t.blocked_since;
                    break;
                }
            }
            let since = stands.expect("it waits at the signal");
            assert!(at_n1(&tr, &tr.trains[&id]).is_none() && into(&tr.trains[&id]));
            if player {
                tr.trains.get_mut(&id).unwrap().driver = Some(5);
                for _ in 0..(60 * 4) {
                    step(&mut tr);
                }
                assert!(into(&tr.trains[&id]) && tr.stats.detours == 0, "the siding is not free");
                tr.trains.remove(&9002);
            }
            let free = if player { tr.clock.minutes } else { since + 10.0 / 60.0 };
            while tr.stats.detours == 0 {
                step(&mut tr);
                assert!(tr.clock.minutes < free + 10.0 / 60.0, "no detour");
            }
            let late = (tr.clock.minutes - free) * 60.0;
            println!("player {player}: detour {late:.1} s after it could");
            assert!((-0.01..=2.5).contains(&late), "{late} s");
            let t = &tr.trains[&id];
            let leg = t.leg.clone().unwrap();
            assert!(leg.platform == "1" && leg.segments.contains(&101) && !leg.segments.contains(&99) && t.route == *leg.segments);
            for _ in 0..(60 * 4) {
                step(&mut tr);
                if at_n1(&tr, &tr.trains[&id]).is_some() {
                    break;
                }
            }
            let e = at_n1(&tr, &tr.trains[&id]).expect("a route from the signal");
            let route = &tr.map.signals[tr.map.signal_index[&e.signal]].routes[e.route - 1];
            assert!(route.segments.contains(&101), "the route over the siding");
            for _ in 0..40 {
                step(&mut tr);
            }
            if player {
                // the train stands: its way and its route stay
                assert!(tr.trains[&id].eoa > e.odo + 100.0 && tr.stats.detours == 1);
                continue;
            }
            let mut ran = HashSet::new();
            for _ in 0..(4 * 60 * 4) {
                step(&mut tr);
                ran.insert(tr.trains[&id].front.0);
                assert!(tr.check_overlaps().iter().all(|p| p.0 != id && p.1 != id));
                if tr.trains[&id].state == State::Dwell {
                    break;
                }
            }
            let t = &tr.trains[&id];
            println!("{:?} at {}, over {ran:?}", t.state, t.stop().unwrap().station);
            assert!(t.state == State::Dwell && t.stop().unwrap().station == "Hpo" && t.front.0 == 54, "it arrives");
            assert!(ran.contains(&101) && !ran.contains(&99), "over the siding");
            assert_eq!(tr.stats.detours, 1);
        }
    }

    /// Trains appear as the game spawns them: where a train stops that came in the game's
    /// direction, never the other way round, with the car order that direction gives.
    #[test]
    fn trains_appear_the_right_way_round() {
        let Some(mut tr) = berlin(4.0 * 60.0 + 30.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut seen: HashSet<u16> = HashSet::new();
        let mut count = [0, 0];
        // where the end with the first car is, and whether it leads
        let mut ends: HashMap<u16, ([f64; 2], bool)> = HashMap::new();
        let mut turned = 0;
        for _ in 0..(90 * 60) {
            tr.clock.advance(1.0);
            tr.update(1.0);
            // a train is never turned round on the spot: its first car stays where it is, also
            // when the train changes ends
            for t in tr.trains.values() {
                let tail = *tr.router.tail_of(t.front, &t.trail, t.length).last().unwrap();
                let (segment, distance) = if t.rear_leads { (tail.0, tail.1) } else { t.front };
                let Some(at) = tr.map.position(segment, distance) else { continue };
                if let Some((before, led)) = ends.insert(t.id, (at, t.rear_leads)) {
                    let moved = (at[0] - before[0]).hypot(at[1] - before[1]);
                    assert!(moved < 25.0, "train {} ({}): its first car jumped {moved:.0} m", t.id, t.describe());
                    turned += (led != t.rear_leads) as usize;
                }
            }
            for t in tr.trains.values().filter(|t| t.trip().is_some()) {
                if !seen.insert(t.id) || t.state != State::Dwell || t.odo > 0.0 {
                    continue;
                }
                let (arrived, current) = tr.spawn_directions(t).expect("a direction");
                // as the clients see it: one that turns here is routed the other way already
                assert_eq!(t.cab_rear_leads, current == 2, "train {}", t.id);
                let stop = t.stop().unwrap();
                let leg = t.leg.as_ref().unwrap();
                assert_eq!(leg.direction, arrived, "train {}", t.id);
                let at = tr.router.stop_position(&stop.station, &leg.platform, arrived, Some(t.length)).unwrap();
                if arrived == current && t.stop_index + 1 < t.n_real() {
                    let front = if t.cab_rear_leads == t.rear_leads { t.front } else { tr.rear_end(t).unwrap() };
                    assert!(front.0 == at.0 && (front.1 - at.1).abs() < 0.01, "train {} at its stop point", t.id);
                }
                count[t.cab_rear_leads as usize] += 1;
            }
        }
        println!("appeared: {count:?}, {turned} turned");
        assert!(turned > 10, "{turned}");
        assert!(count[0] > 20 && count[1] > 20, "{count:?}");
    }

    /// The game's trains go on with their next trip over midnight, and a server started after
    /// midnight has the last trains of the day before (ControlCenter._generateTimetables).
    #[test]
    fn trains_run_on_over_midnight() {
        for (name, at_night) in [("Berlin", 25), ("Hamburg", 7), ("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 10)] {
            let Some(mut tr) = city(name, 23.75 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            tr.clock.advance(0.5);
            tr.update(0.5);
            let mut joined = 0;
            for t in tr.pending.iter().chain(tr.trains.values()) {
                assert!(t.days.len() == t.chain.len() && t.places.len() == t.chain.len());
                for i in 1..t.chain.len() {
                    let (before, next) = (&t.chain[i - 1], &t.chain[i]);
                    let ends = t.stop_arrival(StopKey { trip: i - 1, real: before.real.len() - 1 });
                    assert!(t.stop_departure(StopKey { trip: i, real: 0 }) >= ends, "{name}: {}", t.describe());
                    assert_eq!((before.followup_id, next.source_id), (Some(next.id), Some(before.id)));
                    joined += (t.days[i] > t.days[i - 1]) as usize;
                }
            }
            println!("{name}: {joined} trains go on over midnight");
            assert!(joined > 0 || name.starts_with("mods"), "{name}");
            // it is the same train before and after
            let mut before: HashSet<u16> = HashSet::new();
            let mut went_on = 0;
            for _ in 0..(35 * 60) {
                tr.clock.advance(1.0);
                tr.update(1.0);
                before.extend(tr.trains.values().filter(|t| t.day() == 0).map(|t| t.id));
                went_on += tr.trains.values().filter(|t| t.day() == 1 && before.remove(&t.id)).count();
            }
            println!("{name}: {went_on} did by {}", tr.clock);
            assert!(went_on > 0 || name.starts_with("mods"), "{name}");
            // at the same time the next night, started just then
            let mut tr = city(name, 20.0).unwrap();
            tr.clock.advance(0.5);
            tr.update(0.5);
            let of_yesterday = tr.trains.values().filter(|t| t.day() == -1).count();
            println!("{name}: {} trains at {}, {of_yesterday} of the day before", tr.trains.len(), tr.clock);
            assert!(tr.trains.len() >= at_night && of_yesterday > 0, "{name}");
        }
    }

    /// Without continueToFollowup another train runs the next trip.
    #[test]
    fn trains_end_where_the_next_trip_is_not_theirs() {
        let cut = |_: &mut MapData, data: &mut GameData| data.timetables.values_mut().for_each(|t| Arc::get_mut(t).unwrap().continues = false);
        let Some(mut tr) = changed_city("Berlin", 7.0 * 60.0, cut) else {
            println!("SKIP: no Berlin data");
            return;
        };
        tr.ensure_days();
        assert!(tr.pending.len() > 1000 && tr.pending.iter().all(|t| t.chain.len() == 1));
    }

    /// A passenger trip that starts where a service run ends starts at once, with its doors open;
    /// a service run that starts where the train stands stays 8 s more (TrainAIController).
    #[test]
    fn trips_change_as_the_game_changes_them() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut arrived: HashMap<u16, f64> = HashMap::new();
        let mut changed: HashMap<u16, (usize, f64)> = HashMap::new();
        let (mut to_passengers, mut to_service) = (0, 0);
        for _ in 0..(20 * 60 * 4) {
            let before: HashMap<u16, (usize, bool, bool)> = tr
                .trains
                .values()
                .filter(|t| t.state == State::Dwell && t.trip().is_some())
                .map(|t| (t.id, (t.trip_index, t.trip().unwrap().is_service_run, tr.next_trip_starts_at_once(t))))
                .collect();
            tr.clock.advance(0.25);
            tr.update(0.25);
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                if t.state != State::Dwell {
                    if let Some((trip, since)) = changed.remove(&t.id).filter(|c| c.0 == t.trip_index) {
                        assert!((now - since) * 60.0 >= MIN_DWELL - 0.01, "{}: trip {trip} left after {:.1} s", t.describe(), (now - since) * 60.0);
                        to_service += 1;
                    }
                    arrived.remove(&t.id);
                    continue;
                }
                let at = *arrived.entry(t.id).or_insert(now);
                let Some(&(trip, service, at_once)) = before.get(&t.id) else { continue };
                if trip + 1 != t.trip_index {
                    if service && at_once && !t.turn_pending && now >= t.turning_until {
                        panic!("{} waits for nothing", t.describe());
                    }
                    continue;
                }
                if service && !t.trip().unwrap().is_service_run && t.stop().unwrap().open_doors {
                    assert!(t.doors == Doors::Open, "{}", t.describe());
                    to_passengers += (now - at < 0.02) as usize;
                } else if !service && t.trip().unwrap().is_service_run && t.stop().unwrap().open_doors && t.stop().unwrap().stop_at_station {
                    changed.insert(t.id, (t.trip_index, now));
                }
            }
        }
        println!("{to_passengers} at once into a passenger trip, {to_service} into a service run");
        assert!(to_passengers > 2 && to_service > 2);
    }

    /// A map can have the AI pass an aspect slower than the signal says (speedLimitAI).
    #[test]
    fn the_ai_passes_signals_at_its_own_speed() {
        const SLOW: f64 = 20.0;
        let slow = |map: &mut MapData, _: &mut GameData| {
            for s in &mut map.signals {
                s.aspects_ai = s.aspects.iter().flatten().map(|(name, _)| (name.clone(), SLOW)).collect();
            }
        };
        let Some(mut tr) = changed_city("Berlin", 7.0 * 60.0, slow) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let (mut passed, mut faster_between) = (0, 0);
        for _ in 0..(5 * 60 * 4) {
            let ahead: HashMap<u16, f64> = tr
                .trains
                .values()
                .filter_map(|t| Some((t.id, t.signal_routes.iter().filter(|e| e.ai_speed.is_some() && e.choose_at.is_none()).map(|e| e.odo).find(|&o| o > t.odo)?)))
                .collect();
            tr.clock.advance(0.25);
            tr.update(0.25);
            for t in tr.trains.values().filter(|t| t.driver.is_none()) {
                faster_between += (t.speed > 1.5 * SLOW * KMH) as usize;
                if ahead.get(&t.id).is_some_and(|&odo| odo <= t.odo && t.odo - odo < 5.0) {
                    // it brakes to that speed a little before the signal and speeds up behind it
                    assert!(t.speed <= SLOW * KMH + 1.5, "{}: {:.0} km/h", t.describe(), t.speed / KMH);
                    passed += 1;
                }
            }
        }
        assert!(passed > 50 && faster_between > 100, "{passed} {faster_between}");
    }

    /// Track without routes: the signal behind it clears once the train has reached the login
    /// trigger before it (RouteSection.canSetRoute).
    #[test]
    fn signals_wait_for_the_login() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        for _ in 0..120 {
            tr.clock.advance(1.0);
            tr.update(1.0);
        }
        // a train with a signal at least 300 m ahead and no other before it
        let (id, s_sig) = tr
            .trains
            .values()
            .find_map(|t| {
                let first = tr.signals_along(t, 0.0, f64::MAX).into_iter().find(|x| x.2)?;
                (first.0 > 300.0 && tr.pos_at(t, first.0).is_some()).then_some((t.id, first.0))
            })
            .expect("a train far from its signal");
        let train = tr.trains.remove(&id).unwrap();
        assert!(!tr.waits_for_login(&train, s_sig), "no login trigger on this map");
        let login = tr.pos_at(&train, 150.0).unwrap();
        tr.logins.insert(login.0, vec![login.1]);
        assert!(!tr.waits_for_login(&train, s_sig), "only on track without routes");
        let signal = tr.pos_at(&train, s_sig).unwrap();
        let mut map = MapData::load(std::path::Path::new(&tr.map.source)).unwrap();
        let everywhere = crate::mapdata::Channel { start: Some(INDEPENDENT), distances: vec![], values: vec![] };
        map.segments.get_mut(&signal.0).unwrap().channels.insert("OperationMode".into(), everywhere);
        tr.map = Arc::new(map);
        assert!(tr.waits_for_login(&train, s_sig), "150 m before the trigger");
        tr.logins.insert(login.0, vec![login.1 - 160.0]);
        assert!(!tr.waits_for_login(&train, s_sig), "behind the trigger");
    }

    /// The route a train waits for leads to a stop it passes: that one's other platforms count
    /// (ControlCenterTrip.updateAlternativePlatform), and the clients are told.
    #[test]
    fn passed_stops_have_other_platforms_too() {
        // no map has such stops yet: the trains pass every stop on the way, on any platform
        let pass = |map: &mut MapData, data: &mut GameData| {
            for trip in data.timetables.values_mut().map(|t| Arc::get_mut(t).unwrap()) {
                let last = trip.stops.len().saturating_sub(1);
                for stop in trip.stops.iter_mut().take(last).skip(1).filter(|s| !s.turn_around) {
                    let Some(station) = map.stations.get(&stop.station) else { continue };
                    let others = station.platforms.iter().map(|p| p.number.clone()).filter(|p| Some(p) != stop.platform.as_ref());
                    stop.alt_platforms = others.collect();
                    stop.stop_at_station = false;
                    stop.wait_for_departure = false;
                }
            }
        };
        let Some(mut tr) = changed_city("Hamburg", 7.0 * 60.0, pass) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let mut switched = 0;
        for _ in 0..(5 * 60) {
            tr.clock.advance(1.0);
            tr.update(1.0);
            let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Running && !t.vias.is_empty()).map(|t| t.id).collect();
            for id in ids {
                let mut t = tr.trains.remove(&id).unwrap();
                let s_eoa = (t.eoa - t.odo).max(0.0);
                let next = t.vias.iter().find(|v| v.1 > t.odo + s_eoa).copied();
                let old = t.leg.clone().unwrap();
                let Some((key, _)) = next.filter(|n| old.vias.iter().any(|v| v.0 == n.0)) else {
                    tr.trains.insert(id, t);
                    continue;
                };
                let planned = t.stop_at(key).platform.clone();
                let others = t.stop_at(key).alt_platforms.clone();
                let at = t.chain[key.trip].real[key.real];
                let before = t.route.clone();
                // is the stop point of a platform on the train's way?
                let runs_over = |tr: &Traffic, t: &Train, platform: &str| {
                    let pos = tr.router.stop_candidates(&t.stop_at(key).station, &[platform.to_string()], Some(t.length));
                    pos.iter().any(|p| t.route.contains(&p.2 .0))
                };
                let as_planned = runs_over(&tr, &t, planned.as_ref().unwrap());
                let occupancy = tr.occupancy(Some(&t));
                tr.events.clear();
                if tr.other_platform_to_pass(&mut t, key, &old, s_eoa, &occupancy) {
                    let now = t.stop_at(key).platform.clone();
                    assert!(now != planned && others.contains(now.as_ref().unwrap()));
                    let leg = t.leg.as_ref().unwrap();
                    assert!(runs_over(&tr, &t, now.as_ref().unwrap()), "{} {planned:?} -> {now:?}", t.stop_at(key).station);
                    assert_eq!((leg.stop, &leg.platform, leg.direction), (old.stop, &old.platform, old.direction));
                    let told: Vec<&Data> = tr.events.iter().filter(|e| e.0 == msg::TRAIN_PLATFORM).map(|e| &e.1).collect();
                    assert!(told.len() == 1 && Some(told[0].str("platform")) == now.as_deref() && told[0].int("stopIndex") == at as i64 + 1);
                    // not where it was on its way over that platform already
                    switched += (as_planned && t.route != before) as usize;
                } else {
                    assert!(t.route == before && t.stop_at(key).platform == planned, "nothing changes otherwise");
                }
                tr.trains.insert(id, t);
            }
            if switched > 0 {
                break;
            }
        }
        println!("{switched} switched by {}, {} by themselves", tr.clock, tr.stats.platform_switches);
        assert!(switched > 0, "no train could switch");
    }

    /// Two trains never have the same number: without free ones another composition of the trip
    /// runs, without any the train waits (ControlCenter._drawTrainCompositionWithFreeNumbers).
    #[test]
    fn trains_need_free_numbers() {
        let unit = |max: i64| Draw::Unit { pool: "all".into(), min: 501, max, step: 1, draws: vec![] };
        let taken = |numbers: &[i64]| numbers.iter().map(|n| ("unit:all".to_string(), n.to_string())).collect::<HashSet<_>>();
        assert!(has_free_numbers(&[unit(502), unit(502)], &taken(&[])));
        assert!(!has_free_numbers(&[unit(502), unit(502)], &taken(&[501])));
        // a pool vehicle: one of its types has to have some, besides what the others take
        let pool = |weight| Draw::Pick(vec![("a".into(), 1.0, vec![unit(502)]), ("b".into(), weight, vec![])]);
        assert!(has_free_numbers(&[pool(0.0), pool(0.0)], &taken(&[])));
        assert!(!has_free_numbers(&[unit(502), pool(0.0)], &taken(&[502])));
        assert!(has_free_numbers(&[unit(502), pool(1.0)], &taken(&[502])));

        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        tr.ensure_days();
        let i = tr.pending.iter().position(|t| t.chain[0].compositions.iter().filter(|c| c.1 > 0.0).count() > 1 && t.composition == t.base_composition).unwrap();
        let mut train = tr.pending.swap_remove(i);
        let names: Vec<String> = train.chain[0].compositions.iter().filter(|c| c.1 > 0.0).map(|c| c.0.clone()).collect();
        let mut data = GameData::load(std::path::Path::new(&tr.data.source)).unwrap();
        let none = Draw::Unit { pool: "none".into(), min: 1, max: 0, step: 1, draws: vec![] };
        let draws = data.composition_draws.as_mut().unwrap();
        names.iter().filter(|n| **n != names[1]).for_each(|n| drop(draws.insert(n.clone(), vec![none.clone()])));
        tr.data = Arc::new(data);
        train.composition = names[0].clone();
        train.base_composition = names[0].clone();
        assert!(!tr.has_numbers_for(&names[0], &names[0]) && tr.pick_with_numbers(&mut train));
        assert_eq!((&train.composition, train.length), (&names[1], tr.composition_data(&names[1], &names[1]).0));
        let mut data = GameData::load(std::path::Path::new(&tr.data.source)).unwrap();
        names.iter().for_each(|n| drop(data.composition_draws.as_mut().unwrap().insert(n.clone(), vec![none.clone()])));
        tr.data = Arc::new(data);
        assert!(matches!(tr.try_spawn(train), Err(Some(_))));
    }

    fn berlin(minute: f64) -> Option<Traffic> {
        city("Berlin", minute)
    }

    fn city(name: &str, minute: f64) -> Option<Traffic> {
        changed_city(name, minute, |_, _| {})
    }

    /// The city with something its map does not have.
    fn changed_city(name: &str, minute: f64, change: impl FnOnce(&mut MapData, &mut GameData)) -> Option<Traffic> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
        let (map, data) = (crate::maps::find_export(name, &dir)?, crate::maps::find_data(name, &dir)?);
        let (mut map, mut data) = (MapData::load(&map).ok()?, GameData::load(&data).ok()?);
        change(&mut map, &mut data);
        let off_map = data.mark_off_map(&map);
        let clock = WorldClock::new(crate::dates::parse_iso("2026-12-21").unwrap(), minute, 1.0);
        Some(Traffic::new(Arc::new(map), Arc::new(data), clock, 3, 1, off_map))
    }

    /// A trip has the route sections to one more stop while there are at most ten of them, those
    /// the train is still in counted (ControlCenterTrip.executeCurrentCommand).
    #[test]
    fn trips_plan_ten_sections_ahead() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut seen = [0; 2];
        for i in 0..(10 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            if i % 20 != 0 {
                continue;
            }
            for t in tr.trains.values().filter(|t| t.state == State::Running && t.driver.is_none()) {
                let (sections, _) = tr.route_sections(t);
                // it moved on after it looked: what it left since can be one section
                if !t.ahead_end {
                    assert!(sections >= SECTIONS_AHEAD, "train {}: only {sections} sections planned", t.id);
                    seen[0] += 1;
                }
                // without the last stop it had room for one more
                let points = t.stop_points();
                if points.len() > 2 {
                    let (before, last) = (points[points.len() - 2].s, points[points.len() - 1].s);
                    let to_last = tr.signals_along(t, before + 0.01, last).iter().filter(|x| x.2 && tr.ends_section_of(t, x.0, x.1)).count();
                    assert!(sections - to_last <= SECTIONS_AHEAD, "train {}: {sections} sections, {to_last} to the last stop", t.id);
                    seen[1] += 1;
                }
            }
        }
        assert!(seen.iter().all(|&n| n > 100), "{seen:?}");
    }

    /// Of two trains due at the same time the game mostly takes the one first in its list, but it
    /// may be anywhere in the list just then.
    #[test]
    fn trains_due_together_appear_in_the_order_of_the_list() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        tr.ensure_days();
        tr.list_length = 1000;
        let mut first = |places: [i64; 2]| {
            let mut count = 0;
            for _ in 0..1000 {
                let mut due: Vec<Train> = tr.pending.drain(..2).collect();
                for (t, place) in due.iter_mut().zip(places) {
                    (t.days, t.trip_index, t.places) = (vec![0], 0, vec![place]);
                }
                tr.in_list_order(&mut due);
                count += (due[0].places[0] == places[0]) as i32;
                tr.pending.splice(0..0, due);
            }
            count
        };
        assert!(first([10, 11]) > 980);
        assert!(first([11, 10]) < 20);
        assert!((600..730).contains(&first([0, 999]))); // a third of the list lies between them
    }

    /// A train at a stop reaches the exit signal at its departure and those behind it later, by the
    /// length of the sections between (RouteSection.getETA), also with only one stop before them.
    #[test]
    fn eta_counts_the_way_behind_the_exit_signal() {
        let Some(mut tr) = city("Hamburg", 12.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let mut seen = 0;
        for _ in 0..(10 * 60) {
            tr.clock.advance(1.0);
            tr.update(1.0);
            let now = tr.clock.minutes;
            // until shortly before the departure: then the way to the exit signal is longer than the wait
            for t in tr.trains.values().filter(|t| t.state == State::Dwell && t.vias.is_empty() && t.depart_at > now + 0.5) {
                let ends = tr.section_ends(t, 0.0, 2);
                let next_stop = t.stop_points().get(1).map_or(0.0, |p| p.s);
                if ends.len() < 2 || ends[1] >= next_stop || ends[0] > 300.0 {
                    continue;
                }
                let etas = [tr.eta(t, ends[0]), tr.eta(t, ends[1])];
                let way = (ends[1] - ends[0]) / clearance::ETA_SPEED / 60.0;
                assert!((etas[1] - etas[0] - way).abs() < 0.01, "{}: {etas:?}, {ends:?}", t.describe());
                seen += 1;
            }
        }
        assert!(seen > 100, "{seen}");
    }

    /// Hamburg has no interlocking, but routes are set at most 3 blocks ahead of a train.
    #[test]
    fn hamburg_sets_routes_three_blocks_ahead() {
        let Some(mut tr) = city("Hamburg", 7.25 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        assert_eq!(tr.clearance.max_blocks_ahead, Some(3));
        let mut seen: HashSet<(u16, String, i64)> = HashSet::new();
        let mut ahead = [0; 3];
        let signs: Vec<&str> = tr.map.signals.iter().filter(|s| s.shunting_sign).map(|s| s.id.split("_C_").next().unwrap()).collect();
        assert_eq!(signs, ["BP_ShuntingStopSign"; 3]);
        let mut past_sign = 0;
        for _ in 0..(15 * 60 * 2) {
            let before: HashMap<u16, f64> = tr.trains.values().map(|t| (t.id, t.odo)).collect();
            tr.clock.advance(0.5);
            tr.update(0.5);
            for t in tr.trains.values() {
                let new: Vec<&RouteEntry> = t.signal_routes.iter().filter(|e| seen.insert((t.id, e.signal.clone(), e.odo.round() as i64))).collect();
                let Some(&odo) = before.get(&t.id) else { continue };
                for e in new {
                    // counted from where the train is now: it may just have passed a signal
                    let n = tr.blocks_in_front(t, e.odo - t.odo, tr.map.signal_index[&e.signal]);
                    assert!(n < 3, "train {} {}: route set {n} blocks ahead ({:.0} m)", t.id, e.signal, e.odo - odo);
                    ahead[n] += 1;
                    // the sign for shunting trains before Roedingsmarkt is no block for the others
                    let sign = |x: &(f64, usize, bool)| x.2 && tr.map.signals[x.1].shunting_sign;
                    past_sign += (n == 2 && tr.signals_along(t, 0.0, e.odo - t.odo).iter().any(sign)) as usize;
                }
            }
        }
        assert!(ahead[2] > 20 && past_sign > 5, "{ahead:?} {past_sign}");
        assert!(tr.stats.route_waits.get("maxBlocksAhead").is_some_and(|&n| n > 0), "{:?}", tr.stats.route_waits);
        assert!(berlin(7.0 * 60.0).is_none_or(|b| b.clearance.max_blocks_ahead.is_none()), "Berlin has an interlocking");
    }

    /// Routes that end at a signal for shunting trains are for those only: on the others' way the
    /// sign (Hamburg's "Halt fuer Kehrfahrten" before Roedingsmarkt) would stay at stop.
    #[test]
    fn only_shunting_trains_get_shunting_routes() {
        for (name, start) in [("Hamburg", 14.5 * 60.0), ("Berlin", 7.0 * 60.0)] {
            let Some(mut tr) = city(name, start) else {
                println!("SKIP: no {name} data");
                continue;
            };
            // every sign on the way of another route: past it, up to it, and past it to a stop behind
            let mut signs = 0;
            for (i, sig) in tr.map.signals.iter().enumerate() {
                for (n, short) in sig.routes.iter().enumerate().filter(|(_, r)| r.shunting) {
                    let Some((o, over)) = sig.routes.iter().enumerate().find(|(_, r)| !r.shunting && r.segments == short.segments) else { continue };
                    let (short, long) = (tr.length_of_route(i, n + 1), tr.length_of_route(i, o + 1));
                    assert!(short + 1.0 < long, "{}: {short} {long}", sig.id);
                    let matched = |to: Option<f64>| tr.match_route(i, &over.segments, to);
                    assert_eq!(matched(None), Some((o + 1, false)), "{}", sig.id);
                    assert_eq!(matched(Some(long)), Some((o + 1, false)), "{}", sig.id);
                    assert_eq!(matched(Some(short - 5.0)), Some((n + 1, false)), "{}", sig.id);
                    signs += 1;
                }
            }
            let (mut past, mut shunting) = (0, 0);
            for _ in 0..(20 * 60 * 2) {
                tr.clock.advance(0.5);
                tr.update(0.5);
                for (kind, d) in std::mem::take(&mut tr.events) {
                    let Some(t) = tr.trains.get(&(d.int("trainId") as u16)).filter(|_| kind == msg::ROUTE_SET) else { continue };
                    let Some(e) = t.signal_routes.iter().find(|e| e.signal == d.str("signal")) else { continue };
                    let sig = &tr.map.signals[tr.map.signal_index[&e.signal]];
                    let route = &sig.routes[e.route - 1];
                    let others = sig.routes.iter().any(|r| !r.shunting && r.segments == route.segments);
                    if route.shunting && others {
                        assert!(Traffic::shunts_to(t, e.odo - t.odo).is_some(), "train {} ({}) at {}", t.id, t.describe(), e.signal);
                        shunting += 1;
                    } else if sig.routes.iter().any(|r| r.shunting && r.segments == route.segments) {
                        past += 1;
                    }
                }
            }
            println!("{name}: {signs} signs, {past} routes past one, {shunting} for shunting trains");
            assert!(name != "Hamburg" || (signs > 0 && past > 0), "{signs} signs, {past} routes");
        }
    }

    /// A station can have a name for each line end (Hamburg: BK and BA, detectorStation). A trip from
    /// the other name starts where the last one ended, with open doors, also from an alternative
    /// platform (ControlCenterTrip, Timetable.dontCloseDoorsAtStop).
    #[test]
    fn a_station_with_two_names_is_one() {
        let Some(mut tr) = city("Hamburg", 19.0 * 60.0 + 55.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let other_name = |a: &Stop, b: &Stop| a.station != b.station && a.track_station == b.track_station;
        let mut alternatives = 0;
        for t in tr.data.timetables.values() {
            let Some(next) = t.followup_id.and_then(|f| tr.data.timetables.get(&f)) else { continue };
            let (Some(last), Some(first)) = (t.stops.last(), next.stops.first()) else { continue };
            if other_name(last, first) {
                assert!(first.is_where(last, first.platform.as_deref().unwrap()) && !first.is_where(last, "99"));
                for alt in &first.alt_platforms {
                    assert!(first.is_where(last, alt), "{}/{alt} -> {}", last.station, first.station);
                    alternatives += 1;
                }
            }
        }
        assert!(alternatives > 0);
        let mut changed = 0;
        for _ in 0..(20 * 60 * 2) {
            let before: HashMap<u16, (Stop, usize, f64)> =
                tr.trains.values().filter(|t| t.doors == Doors::Open).filter_map(|t| Some((t.id, (t.stop()?.clone(), t.trip_index, t.odo)))).collect();
            tr.clock.advance(0.5);
            tr.update(0.5);
            for t in tr.trains.values() {
                let (Some((stop, trip, odo)), Some(now)) = (before.get(&t.id), t.stop()) else { continue };
                if t.trip_index == trip + 1 && other_name(stop, now) && !t.trip().unwrap().is_service_run {
                    assert!(t.state == State::Dwell && t.doors == Doors::Open && t.odo == *odo, "train {} from {} to {}", t.id, stop.station, now.station);
                    changed += 1;
                }
                let waits = t.state == State::Dwell && t.doors != Doors::Open && t.stop_index + 1 >= t.n_real();
                let next = t.chain.get(t.trip_index + 1).filter(|n| !n.is_service_run && !n.real.is_empty());
                assert!(!waits || next.is_none_or(|n| !other_name(now, n.real_stop(0))), "train {} closed its doors at {}", t.id, now.station);
            }
        }
        assert!(changed > 0, "no trip from the other name");
    }

    /// A train in a siding whose next trip starts at a platform stays there until shortly before:
    /// the signal out of it waits for 1.5 min before the departure, and the routes are set at most
    /// 4 min ahead (ControlCenterTrip._createRouteSectionsTo). It ran at once and stood at the
    /// platform for 10 minutes.
    #[test]
    fn trains_wait_in_the_siding_for_their_next_trip() {
        for (name, start) in [("Berlin", 370.0), ("Hamburg", 300.0)] {
            let Some(mut tr) = city(name, start) else {
                println!("SKIP: no {name} data");
                continue;
            };
            let mut waiting: HashMap<u16, (usize, f64)> = HashMap::new(); // train -> its next trip, when that departs
            let mut arrived = 0;
            for _ in 0..(45 * 60 * 2) {
                tr.clock.advance(0.5);
                tr.update(0.5);
                let now = tr.clock.minutes;
                for t in tr.trains.values().filter(|t| t.state == State::Dwell) {
                    if let Some(&(_, departure)) = waiting.get(&t.id).filter(|w| w.0 == t.trip_index) {
                        waiting.remove(&t.id);
                        assert!(departure - now < 5.5, "{name}: train {} ({}) is there {:.1} min early", t.id, t.describe(), departure - now);
                        arrived += 1;
                    }
                    let next = t.chain.get(t.trip_index + 1).filter(|n| t.stop_index + 1 == t.n_real() && !n.real.is_empty());
                    if let (Some(next), Some(leg)) = (next, &t.leg) {
                        if !next.real_stop(0).is_where(t.stop().unwrap(), &leg.platform) {
                            waiting.insert(t.id, (t.trip_index + 1, t.stop_departure(StopKey { trip: t.trip_index + 1, real: 0 })));
                        }
                    }
                }
            }
            assert!(arrived > 2, "{name}: {arrived}");
        }
    }

    /// `allowOccupied`: the aspect into a platform or siding also shows with a train standing there
    /// (InterlockingManager._isTargetFree), not that of the next route in the list.
    #[test]
    fn an_occupied_track_keeps_its_aspect() {
        let Some(mut tr) = city("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 7.0 * 60.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let map = tr.map.clone();
        for (signal, track, route) in [("PB#A2", "PB Gl4c", "a2-4"), ("PB#A2", "PB Gl3c", "a2-3"), ("HMS#A1", "HMS Gl6a", "a1-6")] {
            let sig = map.signals.iter().find(|s| s.name.as_deref() == Some(signal)).unwrap();
            let from = (sig.segment.unwrap(), sig.distance);
            let path = tr.positions_of(track).into_iter().filter_map(|to| tr.router.path(from, to));
            let path = path.min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
            tr.switches.set_path(&path.1);
            for free in [true, false] {
                let choice = tr.signal_speeds.choose(&tr.router, &tr.switches, sig, &[], None, 0.0, &|_| free).unwrap();
                assert_eq!((choice.route.as_str(), choice.aspect.as_deref()), (route, Some("Hp4")), "{signal} to {track}, free: {free}");
            }
        }
    }

    /// A direction block also holds back trains at signals without an interlocking route
    /// (InterlockingManager.allowsClearance asks it first): Kfo#R1 against a train from Wt.
    #[test]
    fn direction_blocks_hold_at_every_signal() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        tr.clock.advance(0.5);
        tr.update(0.5);
        let map = tr.map.clone();
        let sig = map.signals.iter().position(|s| s.name.as_deref() == Some("Kfo#R1")).unwrap();
        let signal = &map.signals[sig];
        assert!(!tr.clearance.has_rules("Kfo#R1"));
        let marker = map.signals.iter().find(|s| s.name.as_deref() == Some("Wt v.Kfo b")).unwrap().segment.unwrap();
        let into_block = &signal.routes.iter().find(|r| r.segments.contains(&marker)).unwrap().segments;
        let from_wt: Vec<SegId> = into_block.iter().rev().map(|&s| tr.router.reverse(s).unwrap()).collect();

        let mut ids: Vec<u16> = tr.trains.keys().copied().collect();
        ids.sort();
        let (mut own, other) = (tr.trains.remove(&ids[0]).unwrap(), ids[1]);
        tr.trains.retain(|id, _| *id == other);
        let put = |t: &mut Train, route: &[SegId], at: f64| {
            (t.front, t.route, t.state) = ((route[0], at), route.to_vec(), State::Running);
            (t.leg, t.next_leg, t.target, t.exit) = (None, None, None, None);
            t.ahead.clear();
            t.vias.clear();
        };
        put(&mut own, into_block, signal.distance - 5.0);
        // (the other train's route, how far it is set, does it hold the train back)
        for (route, set, denied) in [(&from_wt, 400.0, true), (&from_wt, 0.0, false), (into_block, 400.0, false)] {
            let t = tr.trains.get_mut(&other).unwrap();
            put(t, route, 0.0);
            t.eoa = t.odo + set;
            let why = tr.signal_denied(&mut own, 5.0, sig, &Occupancy::default());
            assert_eq!(why, denied.then_some("directionBlock"), "set {set} m ahead");
        }
    }

    /// The reservation of Nm/4 (signal Nm#N4) counts arrivals, and any train still at the
    /// platform's stop point, also one that is leaving.
    #[test]
    fn platform_reservation_as_the_game_decides_it() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut arrivals = 0;
        for tt in tr.data.timetables.values() {
            for i in 0..tt.real.len() {
                if let Some(a) = tt.real_stop(i).arrival {
                    assert_eq!(tt.real_arrival(i), tt.offset() + a);
                    arrivals += (tt.real_arrival(i) < tt.real_time(i)) as usize;
                } else {
                    assert_eq!(tt.real_arrival(i), tt.real_time(i));
                }
            }
        }
        assert!(arrivals > 0, "no stop with its own arrival");

        let r = clearance::Reservation { station: "Nm".into(), platform: "4".into(), lookahead: 2.0 };
        let mut leaving = 0;
        for _ in 0..(30 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for t in tr.trains.values().filter(|t| t.state == State::Running && !Traffic::is_reserved_stop(t, t.stop_key(), &r)) {
                if !tr.aim_occupied(0, &r) || tr.aim_occupied(t.id, &r) {
                    continue; // not this train at the stop point
                }
                let other = tr.trains.values().find(|o| o.id != t.id).unwrap();
                assert!(tr.platform_reserved(other, &r), "train {} is still in the platform", t.id);
                leaving += 1;
            }
        }
        assert!(leaving > 0, "no train seen leaving Nm/4");
    }

    /// The track of a route's part is free once the train has left that part, although the
    /// tail still stands in the same segment (a train parked just clear of a switch).
    #[test]
    fn track_is_freed_in_the_parts_of_the_route() {
        let Some(mut tr) = city("Hamburg", 22.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let mut freed = 0;
        for _ in 0..(15 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for t in tr.trains.values() {
                for h in t.held.iter().filter(|h| !h.turned && h.left_at.is_some()) {
                    for &(seg, lo, hi, end) in &t.reserved {
                        assert!(hi - lo <= end - h.end_odo + 0.01, "train {}: segment {seg} still reserved behind it", t.id);
                        freed += (hi - lo < tr.router.length(seg) - 0.01 && (hi - lo - (end - h.end_odo)).abs() < 0.01) as usize;
                    }
                }
            }
        }
        assert!(freed > 0, "no train left a part inside a segment");
    }

    /// Trains behind one that waits for its departure time are not stuck.
    #[test]
    fn waiting_for_a_train_ahead_of_its_time_is_not_stuck() {
        let Some(mut tr) = city("Hamburg", 12.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        for _ in 0..240 {
            tr.clock.advance(0.5);
            tr.update(0.5);
        }
        let now = tr.clock.minutes;
        let mut ids: Vec<u16> = tr.trains.keys().copied().collect();
        ids.sort();
        let (first, second, third) = (ids[0], ids[1], ids[2]);
        let set = |tr: &mut Traffic, id: u16, state: State, depart: f64, by: Option<u16>| {
            let t = tr.trains.get_mut(&id).unwrap();
            (t.state, t.depart_at, t.blocked_by) = (state, depart, by);
        };
        set(&mut tr, first, State::Dwell, now + 40.0, None);
        set(&mut tr, second, State::Running, now, Some(first));
        set(&mut tr, third, State::Running, now, Some(second));
        let waits = |tr: &Traffic, id: u16| tr.waits_for_timetable(&tr.trains[&id], now);
        assert!(waits(&tr, second) && waits(&tr, third), "behind it, and in the queue");
        set(&mut tr, first, State::Dwell, now - 1.0, None);
        assert!(!waits(&tr, second), "its time has come");
        set(&mut tr, first, State::Running, now, Some(third));
        assert!(!waits(&tr, second) && !waits(&tr, third), "they block each other");

        let parked = tr.data.timetables.values().find(|t| t.is_parking).unwrap().clone();
        set(&mut tr, first, State::Dwell, now + 300.0, None);
        let t = tr.trains.get_mut(&first).unwrap();
        (t.chain, t.trip_index) = (vec![parked], 0);
        assert!(!waits(&tr, second), "parked for the night");
    }

    /// A route stays locked in parts, each until the whole train has left it and 1-5 s more.
    #[test]
    fn routes_stay_locked_behind_the_train() {
        let Some(mut tr) = berlin(20.0 * 60.0 + 27.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let release = |name: &str| {
            let i = tr.map.signals.iter().position(|s| s.name.as_deref() == Some(name)).unwrap();
            (tr.release_times[i] * 60.0).round()
        };
        assert_eq!((release("Go#D2"), release("U#K5")), (4.0, 2.0), "SpDrS, ESTW");

        // (train, end of the part) -> when the train had left it
        let mut left: HashMap<(u16, i64), f64> = HashMap::new();
        let (mut released, mut split) = (0, 0);
        for _ in 0..(5 * 60 * 5) {
            tr.clock.advance(0.2);
            tr.update(0.2);
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                let tail = t.odo - t.length + END_TO_BOGIE;
                split += t.held.iter().filter(|h| t.held.iter().filter(|o| o.signal_odo == h.signal_odo).count() > 1).count();
                for h in t.held.iter().filter(|h| !h.turned && tr.still_held(h)) {
                    let mine = tr.held_by_others(&h.pieces, t.id, &[]);
                    let theirs = tr.held_by_others(&h.pieces, 0, &[]);
                    assert!(theirs, "locked for the others");
                    assert!(mine || !tr.held_by_others(&h.pieces, 0, &h.pieces), "a train's own route doesn't count");
                    if h.end_odo <= tail {
                        let since = *left.entry((t.id, h.end_odo.round() as i64)).or_insert(now);
                        assert!((now - since) * 60.0 < h.release * 60.0 + 0.5, "train {} keeps a part too long", t.id);
                        released += 1;
                    } else {
                        assert!(h.left_at.is_none(), "train {} still in the part", t.id);
                    }
                }
            }
        }
        assert!(released > 100 && split > 0, "{released} {split}");
    }

    /// A train that changed ends keeps its way into the platform locked until it has left it.
    #[test]
    fn routes_stay_locked_under_a_turned_train() {
        let Some(mut tr) = berlin(6.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let (mut standing, mut released) = (0, 0);
        let mut before: HashSet<u16> = HashSet::new();
        for _ in 0..(25 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            let mut locked = HashSet::new();
            for t in tr.trains.values().filter(|t| t.held.iter().any(|h| h.turned)) {
                let on = tr.stands_on(t);
                let under = |h: &Held| h.pieces.iter().any(|p| on.iter().any(|o| o.0 == p.0 && o.1.max(p.1) < o.2.min(p.2) - 0.01));
                let mut turned = t.held.iter().filter(|h| h.turned).peekable();
                while turned.peek().is_some_and(|h| h.left_at.is_some()) {
                    turned.next();
                }
                if let Some(h) = turned.next() {
                    assert!(under(h), "train {} has left the part", t.id);
                    assert!(tr.held_by_others(&h.pieces, 0, &[]) && !tr.held_by_others(&h.pieces, t.id, &[]), "locked for the others only");
                    locked.insert(t.id);
                    standing += 1;
                }
            }
            released += before.iter().filter(|id| tr.trains.contains_key(id) && !locked.contains(id)).count();
            before = locked;
        }
        assert!(standing > 0 && released > 0, "{standing} {released}");
    }

    /// Aspects look at trains and locked routes; the authority of a train that appeared at a
    /// platform is no route (K#N1 behind a train that starts at Krumme Lanke).
    #[test]
    fn authority_without_a_route_does_not_lower_an_aspect() {
        let Some(mut tr) = berlin(12.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        for _ in 0..240 {
            tr.clock.advance(0.5);
            tr.update(0.5);
        }
        let map = tr.map.clone();
        let named = |name: &str| map.signals.iter().position(|s| s.name.as_deref() == Some(name)).unwrap();
        let (n1, d1) = (named("K#N1"), named("K#D1"));
        let to_d1 = map.signals[n1].routes.iter().position(|r| r.target.as_deref() == Some(map.signals[d1].id.as_str())).unwrap() + 1;
        tr.switches.set_path(&map.signals[n1].routes[to_d1 - 1].segments);
        tr.switches.set_path(&map.signals[d1].routes[0].segments);
        let marker = &map.signals[named("K Gl1a")];
        let track = tr.router.canonical_piece(marker.segment.unwrap(), 0.0, marker.distance);
        let mut ids: Vec<u16> = tr.trains.keys().copied().collect();
        ids.sort();
        let (own, other) = (tr.trains.remove(&ids[0]).unwrap(), ids[1]);
        tr.trains.retain(|id, _| *id == other);
        tr.gone.clear();
        tr.physical = Some(Occupancy::new());
        let choice = |tr: &Traffic| tr.choose_aspect(&own, n1, to_d1, own.odo + 200.0, 300.0, &[]).unwrap().route;
        let t = tr.trains.get_mut(&other).unwrap();
        t.held.clear();
        t.reserved = vec![(track.0, track.1, track.2, t.odo + 100.0)];
        assert_eq!(choice(&tr), "n1-1a", "only authority");
        let held = Held { pieces: vec![track], locks: vec![], signal_odo: 0.0, end_odo: 0.0, release: 0.1, left_at: None, turned: true };
        tr.trains.get_mut(&other).unwrap().held.push(held);
        assert_eq!(choice(&tr), "n1", "a locked route");
        tr.trains.get_mut(&other).unwrap().held.clear();
        tr.physical.as_mut().unwrap().insert(track.0, vec![(track.1, track.2, other)]);
        assert_eq!(choice(&tr), "n1", "a train");
    }

    /// A signal's aspect is chosen when it shows, not when its route is locked: the train ahead
    /// may have freed a part by then. The clients get the final choice before they show it.
    #[test]
    fn signals_choose_their_aspect_when_they_show() {
        let Some(mut tr) = berlin(5.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut before: HashMap<(u16, String, i64), (Option<Choice>, bool)> = HashMap::new();
        let (mut changed, mut blocked) = (0, false);
        for _ in 0..(40 * 60 * 5) {
            tr.clock.advance(0.2);
            tr.update(0.2);
            // the traffic rarely does it by itself: a route set as if a part of its way was locked
            if !blocked {
                let open = tr.trains.values_mut().flat_map(|t| t.signal_routes.iter_mut()).find(|e| e.choose_at.is_some() && e.aspect.is_some());
                if let Some(e) = open {
                    (e.aspect, blocked) = (None, true);
                }
            }
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                for e in &t.signal_routes {
                    assert!(e.choose_at.is_none_or(|at| at > now - 0.5 / 60.0), "train {} {}: not chosen in time", t.id, e.signal);
                    let key = (t.id, e.signal.clone(), e.odo.round() as i64);
                    let old = before.insert(key, (e.aspect.clone(), e.choose_at.is_some()));
                    if let Some((aspect, open)) = old.filter(|o| o.0 != e.aspect) {
                        let upgrade = aspect.as_ref().is_some_and(|c| c.upgrade);
                        assert!(open || upgrade, "train {} {}: changed after it showed", t.id, e.signal);
                        changed += open as usize;
                    }
                }
            }
            if changed > 0 && tr.stats.aspects_settled > 0 {
                return;
            }
        }
        panic!("no aspect changed before it showed");
    }

    /// Doors close only when it is time (at least 8 s after arriving, at most 1.5 min early and
    /// only where the game allows it) and the next signal is clear.
    #[test]
    fn doors_close_when_the_train_may_leave() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let (mut left, mut early, mut quick) = (0, 0, 0);
        for _ in 0..(40 * 60 * 2) {
            let open: HashMap<u16, StopKey> = tr.trains.values().filter(|t| t.doors == Doors::Open).map(|t| (t.id, t.stop_key())).collect();
            tr.clock.advance(0.5);
            tr.update(0.5);
            let now = tr.clock.minutes;
            for t in tr.trains.values().filter(|t| t.doors == Doors::Closing && open.get(&t.id) == Some(&t.stop_key())) {
                let (trip, stop) = (t.trip().unwrap(), t.stop().unwrap());
                let stood = (now - t.stopped_since.unwrap()) * 60.0;
                assert!(t.odo == 0.0 || stood >= MIN_DWELL - 0.01, "train {} left after {stood:.1} s", t.id);
                quick += (t.odo > 0.0 && stood < 19.0) as usize;
                let before = t.depart_at - now;
                assert!(before <= LEAVE_EARLY + 1e-6, "train {} left {before:.2} min early", t.id);
                if before > 0.0 {
                    assert!(trip.is_service_run || trip.passengers_end_by(t.stop_index), "train {} left {}/{:?} early", t.id, stop.station, stop.platform);
                    early += 1;
                }
                let next = t.signal_routes.iter().filter(|e| e.odo > t.odo && e.odo - t.odo < 100.0).min_by(|a, b| a.odo.total_cmp(&b.odo));
                if t.stop_index + 1 < t.n_real() {
                    assert!(next.is_none_or(|e| e.clear_at <= now), "train {} closed its doors before a signal at stop", t.id);
                }
                left += 1;
            }
        }
        assert!(left > 200 && early > 0 && quick > 0, "{left} {early} {quick}");
        assert!(tr.stats.signal_waits > 0);
    }

    /// Where the timetable has no stop, the train passes slowly.
    #[test]
    fn trains_pass_stops_without_stopping() {
        let Some(mut tr) = city("Hamburg", 0.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let mut passed = 0;
        for _ in 0..(90 * 60 * 2) {
            let before: Vec<(u16, StopKey, f64)> = tr.trains.values().flat_map(|t| t.vias.iter().map(|v| (t.id, v.0, v.1 - t.odo))).collect();
            tr.clock.advance(0.5);
            tr.update(0.5);
            for (id, key, _) in before.iter().filter(|b| b.2 < PASS_REACHED) {
                let Some(t) = tr.trains.get(id) else { continue };
                // as in the game it brakes for 20 km/h at the stop point, but speeds up again
                // from 15 m before it on (and up to 4.5 m sooner or later in steps of 0.5 s)
                let most = ((20.0 * KMH).powi(2) + 2.0 * (BRAKE + ACCEL) * (PASS_REACHED + 4.5)).sqrt() + 0.5 * ACCEL;
                assert!(t.speed <= most, "train {id} passes at {:.0} km/h", t.speed / KMH);
                passed += (t.state == State::Running && !t.vias.iter().any(|v| v.0 == *key)) as usize;
            }
            for t in tr.trains.values().filter(|t| t.state == State::Dwell && t.odo > 0.0) {
                assert!(!t.trip().unwrap().passes(t.stop_index), "train {} stopped at {}", t.id, t.stop().unwrap().station);
            }
            if passed >= 8 {
                break;
            }
        }
        assert!(passed > 0 && tr.stats.stops_passed as usize >= passed, "{passed}");
    }

    /// Trains appear 1.5 to 0.5 min before the departure from the stop they appear at (when the
    /// world starts up to 8 min before, parked ones at any time), and never twice for the same trip.
    #[test]
    fn trains_appear_in_the_window_of_the_game() {
        let Some(mut tr) = berlin(21.75 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut known = HashSet::new();
        let (mut parked, mut early) = (0, 0);
        for step in 0..(45 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                if known.insert(t.id) {
                    let before = t.depart_at - now;
                    let trip = t.trip().unwrap();
                    if step == 0 && (trip.is_parking || (t.trip_index > 0 && t.stop_index == 0)) {
                        parked += trip.is_parking as usize; // or at a terminus, where its next trip started at once
                        continue;
                    }
                    let window = if step == 0 { -0.01..=SPAWN_AT_START } else { SPAWN_UNTIL - 0.01..=SPAWN_FROM + 0.01 };
                    assert!(window.contains(&before), "train {} {before:.2} min before", t.id);
                    early += (before > SPAWN_FROM + 0.01) as usize;
                }
            }
            let mut trips = HashSet::new();
            for t in tr.trains.values() {
                assert!(trips.insert((t.day(), t.trip().unwrap().game_key())), "{} runs twice", t.describe());
            }
        }
        assert!(known.len() > 40 && parked > 0 && early > 0, "{} {parked} {early}", known.len());
    }

    /// Clients are told that a train stands at its stop also when it opens no doors there: a
    /// parked train is dark and has no driver only then (MP_Puppets.updateParked).
    #[test]
    fn clients_know_which_trains_stand() {
        let Some(mut tr) = berlin(1.5 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut told: HashMap<i64, i64> = HashMap::new(); // train -> stop it stands at
        for _ in 0..(5 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for (t, d) in tr.events.drain(..) {
                if t == msg::TRAIN_STOP {
                    told.insert(d.int("trainId"), d.int("stopIndex"));
                }
            }
        }
        let parked: Vec<&Train> = tr.trains.values().filter(|t| t.state == State::Dwell && t.trip().unwrap().is_parking).collect();
        println!("{} trains parked at {}", parked.len(), tr.clock);
        assert!(parked.len() > 3, "{}", parked.len());
        for t in parked {
            assert_eq!(told.get(&(t.id as i64)), Some(&tr.stop_message(t).int("stopIndex")), "{}", t.describe());
        }
    }

    /// Closing the doors, changing ends, the next trip from the same platform and the place
    /// before a red signal are as the game's AI has them.
    /// A player who doesn't drive on with a clear signal is warned, then the AI is to drive.
    #[test]
    fn idle_players_are_relieved() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.5);
            tr.update(0.5);
        };
        for _ in 0..240 {
            step(&mut tr);
        }
        assert_eq!(tr.idle_takeover, IDLE_TAKEOVER);
        tr.idle_takeover = 100.0;
        let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && t.doors == Doors::Open && !t.is_hidden()).map(|t| t.id).collect();
        let drivers: Vec<(u16, u16)> = ids.iter().zip(1..).filter(|&(&id, player)| tr.take_over(id, player).0).map(|(&id, p)| (id, p)).collect();
        assert!(drivers.len() > 5, "{} trains taken over", drivers.len());
        let mut free: HashMap<u16, f64> = HashMap::new(); // s each may have gone for
        let (mut warned, mut relieved) = (HashMap::new(), HashMap::new());
        for _ in 0..1200 {
            for &(id, player) in &drivers {
                if let Some(t) = tr.trains.get(&id) {
                    let (front, open) = (t.front, t.doors == Doors::Open);
                    tr.player_report(id, player, front.0, front.1, 0.0, open);
                }
            }
            step(&mut tr);
            let now = tr.clock.minutes;
            for (player, t, d) in std::mem::take(&mut tr.notices) {
                assert_eq!(t, msg::PLAYER_IDLE);
                let id = d.int("trainId") as u16;
                assert!(drivers.contains(&(id, player)), "sent to its driver");
                let times = if d.int("seconds") == 0 { &mut relieved } else { &mut warned };
                times.entry(id).or_insert((free.get(&id).copied().unwrap_or(0.0), d.int("seconds")));
            }
            for &(id, _) in &drivers {
                if let Some(t) = tr.trains.get(&id) {
                    let s = free.entry(id).or_insert(0.0);
                    *s = if tr.may_go(t, now) { *s + 0.5 } else { 0.0 };
                    assert!(t.state == State::Running || *s == 0.0, "not before its departure");
                }
            }
        }
        assert!(relieved.len() > 3, "{} of {} drivers relieved", relieved.len(), drivers.len());
        for (id, (s, _)) in &relieved {
            assert!((99.0..=101.0).contains(s), "train {id}: the AI drives after {s} s");
            let (s, left) = warned[id];
            assert!((49.0..=51.0).contains(&s) && left == 50, "train {id}: warned after {s} s, {left} s left");
        }

        // a server can do without
        tr.idle_takeover = 0.0;
        for _ in 0..600 {
            step(&mut tr);
        }
        assert!(tr.notices.is_empty(), "switched off");
    }

    /// Creeping doesn't count as driving on, and a train that doesn't get on with the AI either
    /// is to be taken back.
    #[test]
    fn creeping_players_lose_their_train() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.5);
            tr.update(0.5);
        };
        for _ in 0..240 {
            step(&mut tr);
        }
        tr.idle_takeover = 100.0;
        let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && t.doors == Doors::Open && !t.is_hidden()).map(|t| t.id).collect();
        let drivers: Vec<(u16, u16)> = ids.into_iter().zip(1..).filter(|&(id, player)| tr.take_over(id, player).0).collect();
        let mut seen: HashMap<u16, Vec<(Offence, f64)>> = HashMap::new();
        for round in 0..1200 {
            for &(id, player) in &drivers {
                let Some(t) = tr.trains.get(&id).filter(|t| t.driver.is_some()) else { continue };
                // 0.2 m/s where it may go
                let creep = if tr.may_go(t, tr.clock.minutes) { 0.1 } else { 0.0 };
                let (at, open) = ((t.front.0, t.front.1 + creep), t.doors == Doors::Open);
                if at.1 < tr.router.length(at.0) {
                    tr.player_report(id, player, at.0, at.1, creep * 2.0, open);
                }
            }
            step(&mut tr);
            for (player, id, what) in std::mem::take(&mut tr.offences) {
                assert!(drivers.contains(&(id, player)));
                seen.entry(id).or_default().push((what, f64::from(round) * 0.5));
                if what == Offence::Stalled {
                    assert!(tr.hand_back(id, Some(player)));
                }
            }
        }
        let taken: Vec<_> = seen.values().filter(|v| v.len() == 2).collect();
        assert!(taken.len() > 3, "{} of {} trains taken back", taken.len(), drivers.len());
        for v in taken {
            assert!(v[0].0 == Offence::Idle && v[1].0 == Offence::Stalled, "{v:?}");
            let grace = v[1].1 - v[0].1;
            assert!((IDLE_GRACE - 1.0..IDLE_GRACE + 1.0).contains(&grace), "taken back {grace} s after the AI was to drive");
        }
    }

    /// Who changes ends isn't hurried: the walk doesn't count, and in the other cab the time
    /// starts anew. But not for good.
    #[test]
    fn changing_ends_is_not_idling() {
        for changes in [true, false] {
            let Some(mut tr) = city("Hamburg", 7.0 * 60.0) else {
                println!("SKIP: no Hamburg data");
                return;
            };
            let step = |tr: &mut Traffic| {
                tr.clock.advance(0.5);
                tr.update(0.5);
            };
            let mut found = None;
            for _ in 0..(40 * 60 * 2) {
                step(&mut tr);
                found = tr.trains.values().find(|t| t.state == State::Dwell && t.turn_pending && !t.is_hidden() && !tr.rear_past_signal(t, 30.0)).map(|t| t.id);
                if found.is_some() {
                    break;
                }
            }
            let id = found.expect("a train that turns");
            assert!(tr.take_over(id, 7).0);
            let old_cab = tr.trains[&id].front;
            let mut may_go = 0.0; // s
            let mut in_new_cab = None;
            let mut first = None;
            for round in 0..(40 * 60 * 2) {
                let t = tr.trains.get_mut(&id).unwrap();
                t.depart_at = t.depart_at.min(tr.clock.minutes); // late already
                let walk = t.length / WALK_SPEED;
                if changes && may_go >= walk + 100.0 && in_new_cab.is_none() {
                    in_new_cab = Some(may_go);
                }
                let at = if in_new_cab.is_some() { t.front } else { old_cab };
                tr.player_report(id, 7, at.0, at.1, 0.0, false);
                step(&mut tr);
                let t = &tr.trains[&id];
                if tr.may_go(t, tr.clock.minutes) {
                    may_go += 0.5;
                } else {
                    assert!(may_go == 0.0 || round < 100, "the way stays free");
                }
                if let Some((_, _, d)) = tr.notices.pop() {
                    first = Some((may_go, d.int("seconds"), walk));
                    break;
                }
            }
            let (after, left, walk) = first.expect("warned in the end");
            assert_eq!(left, 60);
            let expected = in_new_cab.unwrap_or(TURN_TIME + walk) + IDLE_TAKEOVER - IDLE_WARNING;
            println!("changes {changes}: warned after {after} s, walk {walk:.0} s");
            // the turn began a little before it could go
            assert!((expected - 45.0..=expected + 2.0).contains(&after), "warned after {after} s, expected {expected}");
            assert!(!changes || after >= expected - 2.0, "all of the time again in the other cab");
        }
    }

    /// A player who drives where the train has no way is warned, and loses it unless they come back.
    #[test]
    fn trains_off_their_way_are_taken_back() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.5);
            tr.update(0.5);
        };
        for _ in 0..240 {
            step(&mut tr);
        }
        let id = tr.trains.values().find(|t| t.state == State::Dwell && !t.is_hidden() && !t.turn_pending && t.has_way_on()).unwrap().id;
        assert!(tr.take_over(id, 7).0);
        let odo = tr.trains[&id].odo;
        let wrong = |tr: &Traffic| {
            // the wrong way, as if from the other cab
            let (seg, d) = tr.rear_end(&tr.trains[&id]).unwrap();
            (seg, d)
        };
        // standing in the other cab, or a few metres, is no harm
        let at = wrong(&tr);
        for _ in 0..400 {
            tr.player_report(id, 7, at.0, at.1, 0.0, false);
            step(&mut tr);
        }
        let mut what = Vec::new();
        let mut run = |tr: &mut Traffic, rounds: usize, back: bool| {
            for n in 0..rounds {
                let t = &tr.trains[&id];
                let front = t.front;
                if back {
                    tr.player_report(id, 7, front.0, front.1, 0.0, false);
                } else {
                    tr.player_report(id, 7, at.0, at.1, 10.0, false);
                    assert!(!tr.is_near_route(id, at.0, at.1), "not passed on to the others");
                }
                step(tr);
                what.extend(std::mem::take(&mut tr.offences).into_iter().filter(|o| matches!(o.2, Offence::Astray | Offence::Lost)).map(|o| (o.2, n)));
            }
            std::mem::take(&mut what)
        };
        assert_eq!(run(&mut tr, 60, false), vec![(Offence::Astray, 9)], "after 50 m at 10 m/s");
        assert!(run(&mut tr, 200, true).is_empty(), "came back");
        let again = run(&mut tr, 200, false);
        assert_eq!(again, vec![(Offence::Astray, 9), (Offence::Lost, 129)], "a minute later");
        assert!(tr.trains[&id].odo >= odo - 0.01 && tr.trains[&id].speed == 0.0, "for the others it stands");
        assert!(run(&mut tr, 200, true).is_empty(), "came back once more");
        tr.wrong_way_take_back = 0.0;
        assert!(run(&mut tr, 300, false).is_empty(), "switched off");
        assert!(tr.hand_back(id, Some(7)));
    }

    /// Whatever a player's game reports: the train is never put into another one, forwards or
    /// backwards, and moves back only so far in all.
    #[test]
    fn player_trains_never_run_into_others() {
        let Some(mut tr) = berlin(7.5 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.5);
            tr.update(0.5);
        };
        for _ in 0..240 {
            step(&mut tr);
        }
        let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && !t.is_hidden()).map(|t| t.id).collect();
        // every second train is driven by somebody who heeds no signal, the others stay in the way
        let wild: Vec<(u16, u16)> = ids.iter().copied().zip(1..).filter(|x| x.1 % 2 == 0).filter(|&(id, p)| tr.take_over(id, p).0).collect();
        let parked: Vec<(u16, u16)> = ids.iter().copied().zip(1..).filter(|x| x.1 % 2 == 1).filter(|&(id, p)| tr.take_over(id, p).0).collect();
        tr.idle_takeover = 0.0;
        let before = tr.check_overlaps();
        let mut touched = 0;
        for _ in 0..1200 {
            for &(id, p) in &parked {
                if let Some(t) = tr.trains.get(&id) {
                    let f = t.front;
                    tr.player_report(id, p, f.0, f.1, 0.0, false);
                }
            }
            for &(id, p) in &wild {
                let Some(t) = tr.trains.get(&id) else { continue };
                // 15 m on, as far as its way is known
                let (mut left, mut at) = (t.front.1 + 7.5, t.front);
                for &seg in &t.route {
                    at = (seg, left.min(tr.router.length(seg)));
                    left -= tr.router.length(seg);
                    if left <= 0.0 {
                        break;
                    }
                }
                touched += usize::from(t.room_odo - t.odo < 1.0);
                tr.player_report(id, p, at.0, at.1, 15.0, false);
            }
            step(&mut tr);
            for pair in tr.check_overlaps() {
                let driven = [pair.0, pair.1].iter().any(|id| wild.iter().any(|w| w.0 == *id));
                assert!(before.contains(&pair) || !driven, "trains {pair:?} in each other");
            }
        }
        assert!(touched > 0, "no train got to another one");

        // backwards: metre by metre, as often as they like
        let mut far = 0.0f64;
        for &(id, p) in &wild {
            let Some(from) = tr.trains.get(&id).map(|t| t.odo) else { continue };
            for _ in 0..60 {
                let Some(t) = tr.trains.get(&id).filter(|t| t.trail.len() > 1 || t.front.1 > 4.0) else { break };
                let at = if t.front.1 > 4.0 {
                    (t.front.0, t.front.1 - 4.0)
                } else {
                    let seg = t.trail[t.trail.len() - 2];
                    (seg, (tr.router.length(seg) + t.front.1 - 4.0).max(0.0))
                };
                tr.player_report(id, p, at.0, at.1, 0.0, false);
                step(&mut tr);
            }
            if let Some(t) = tr.trains.get(&id) {
                far = far.max(from - t.odo);
            }
            for pair in tr.check_overlaps() {
                assert!(before.contains(&pair) || (pair.0 != id && pair.1 != id), "train {id} moved back into another: {pair:?}");
            }
        }
        println!("{} wild trains, at another one {touched} times, moved back {far:.1} m at most", wild.len());
        assert!(far > 10.0 && far <= PLAYER_BACK_MAX + 0.1, "{far} m");

        // switched off: into the next one
        tr.keep_apart = false;
        let mut inside = false;
        for _ in 0..600 {
            for &(id, p) in &wild {
                let Some(t) = tr.trains.get(&id) else { continue };
                let at = (t.front.0, t.front.1 + 7.5);
                if at.1 < tr.router.length(at.0) {
                    tr.player_report(id, p, at.0, at.1, 15.0, false);
                } else if let Some(&seg) = t.route.get(1) {
                    tr.player_report(id, p, seg, at.1 - tr.router.length(at.0), 15.0, false);
                }
            }
            step(&mut tr);
            inside |= tr.check_overlaps().iter().any(|pair| !before.contains(pair) && wild.iter().any(|w| w.0 == pair.0 || w.0 == pair.1));
            if inside {
                break;
            }
        }
        assert!(inside, "keep_apart = false changes nothing");
    }

    /// A player who passed a red signal is put back before it by the client: the server's
    /// train goes back too, still has no route there, and goes on once the signal clears.
    #[test]
    fn trains_put_back_before_a_red_signal() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.2);
            tr.update(0.2);
        };
        for _ in 0..600 {
            step(&mut tr);
        }
        let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && t.doors == Doors::Open && !t.is_hidden()).map(|t| t.id).collect();
        for (id, player) in ids.into_iter().zip(1..) {
            tr.take_over(id, player);
        }
        // they drive at 10 m/s, through red signals too, 2 m or 0.5 m past them; every third
        // one stands in the way of the others for a while
        let mut passed: HashMap<u16, f64> = HashMap::new(); // train -> odo of the signal
        let (mut back, mut cleared) = (0, 0);
        for round in 0..3500 {
            let driven: Vec<u16> = tr.trains.values().filter(|t| t.driver.is_some()).map(|t| t.id).collect();
            for id in driven {
                let t = &tr.trains[&id];
                let (player, room, odo) = (t.driver.unwrap(), t.eoa - t.odo, t.odo);
                if let Some(&signal) = passed.get(&id) {
                    if t.eoa > signal + 1.0 {
                        assert!(t.signal_routes.iter().any(|e| (e.odo - signal).abs() < 1.0), "train {id}: a route from the signal it stands at");
                        passed.remove(&id);
                        cleared += 1;
                    } else {
                        tr.player_report(id, player, t.front.0, t.front.1, 0.0, false);
                    }
                    continue;
                }
                let over = if player % 2 == 0 { 2.0 } else { 0.5 };
                if t.state != State::Running || (player % 3 == 0 && round < 2000) || t.target.is_some_and(|x| x < 12.0) {
                    tr.player_report(id, player, t.front.0, t.front.1, 0.0, t.state == State::Dwell);
                    continue;
                }
                let red = t.eoa_is_signal && room <= 2.0;
                let Some(at) = tr.pos_at(t, if red { room + over } else { 2.0 }) else { continue };
                let (signal, stop) = (odo + room, t.target.map(|x| odo + x));
                tr.player_report(id, player, at.0, at.1, 10.0, false);
                if !red {
                    continue;
                }
                step(&mut tr);
                // the client puts it back 5 m before the signal
                let t = &tr.trains[&id];
                let d = t.odo - (signal - 5.0);
                let tail = tr.router.tail_of(t.front, &t.trail, t.length + d);
                let (mut left, mut place) = (d, t.front);
                for &(seg, lo, hi) in &tail {
                    if left <= hi - lo {
                        place = (seg, hi - left);
                        break;
                    }
                    left -= hi - lo;
                }
                tr.player_report(id, player, place.0, place.1, 0.0, false);
                step(&mut tr);
                let Some(t) = tr.trains.get(&id) else { continue };
                assert!((t.odo - (signal - 5.0)).abs() < 0.01, "train {id}: {} m before the signal", signal - t.odo);
                assert_eq!(t.front.0, place.0);
                assert!((t.front.1 - place.1).abs() < 0.01 && t.route[0] == t.front.0 && *t.trail.last().unwrap() == t.front.0);
                assert!(t.passed_end.is_none());
                let stop_now = t.target.map(|x| t.odo + x);
                assert!(stop.zip(stop_now).is_some_and(|(a, b)| (a - b).abs() < 0.01), "train {id}: its stop is where it was");
                let length: f64 = tr.router.tail_of(t.front, &t.trail, t.length).iter().map(|p| p.2 - p.1).sum();
                assert!(length > t.length - 5.5, "train {id}: its track is taken, {length} m");
                back += 1;
                passed.insert(id, signal);
            }
            step(&mut tr);
        }
        println!("{back} put back, {cleared} went on, {} counted as passed", tr.stats.player_spads);
        assert!(back > 5 && cleared > 3 && tr.stats.player_spads > 0, "{back} put back, {cleared} went on");
        assert_eq!(tr.stats.player_back, back);
    }

    /// A player's train that changed ends past a signal (put back too far in a siding) and then
    /// moves back before it: its way on starts at that signal, with a route from it.
    #[test]
    fn trains_back_before_a_signal_without_route() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.2);
            tr.update(0.2);
        };
        for _ in 0..600 {
            step(&mut tr);
        }
        // trains that run towards a signal shown clear to them, with nothing else before it
        let found: Vec<(u16, f64)> = tr
            .trains
            .values()
            .filter(|t| t.state == State::Running && t.target.is_some_and(|x| x > 150.0))
            .filter_map(|t| t.signal_routes.iter().find(|e| e.odo > t.odo + 1.0).map(|e| (t.id, e.odo)))
            .collect();
        let mut routed = 0;
        for (n, &(id, signal)) in found.iter().enumerate() {
            let back = if n % 2 == 0 { 1.0 } else { 8.0 }; // m: less and more than PLAYER_BACK
            let mut t = tr.trains.remove(&id).unwrap();
            t.driver = Some(n as u16 + 1);
            let ds = signal + 0.6 - t.odo;
            tr.advance(&mut t, ds);
            // as after changing ends here: no route, and the authority given without one
            tr.cancel_all_routes(&mut t);
            t.signal_routes.clear();
            t.eoa = t.odo + 300.0;
            t.eoa_is_signal = false;
            assert!(!tr.back_before_signal(&t, 0.5) && tr.back_before_signal(&t, 1.0), "train {id}: only back before the signal counts");
            let (from, player) = (t.odo, t.driver.unwrap());
            let tail = tr.router.tail_of(t.front, &t.trail, t.length);
            let (mut left, mut place) = (back, t.front);
            for &(seg, lo, hi) in &tail {
                if left <= hi - lo {
                    place = (seg, hi - left);
                    break;
                }
                left -= hi - lo;
            }
            tr.trains.insert(id, t);
            tr.player_report(id, player, place.0, place.1, 0.0, false);
            step(&mut tr);
            let t = &tr.trains[&id];
            assert!((t.odo - (from - back)).abs() < 0.01, "train {id}: back by {back} m, not {}", from - t.odo);
            let route = |t: &Train| t.signal_routes.iter().any(|e| (e.odo - signal).abs() < 1.0);
            assert!(route(t) || t.eoa <= signal + 0.01, "train {id}: no way past the signal without a route from it");
            for _ in 0..600 {
                if route(&tr.trains[&id]) {
                    routed += 1;
                    break;
                }
                tr.player_report(id, player, place.0, place.1, 0.0, false);
                step(&mut tr);
            }
        }
        println!("{} trains, {routed} with a new route", found.len());
        assert!(found.len() >= 5 && routed * 2 > found.len(), "{routed} of {}", found.len());
    }

    /// The same with a route: the train used it up when it passed the signal (its client may have
    /// shown stop there all the same), so it is cancelled and sent again. On any map.
    #[test]
    fn trains_put_back_get_their_route_again() {
        for name in ["Berlin", "Hamburg"] {
            let Some(mut tr) = city(name, 14.5 * 60.0) else {
                println!("SKIP: no {name} data");
                continue;
            };
            let step = |tr: &mut Traffic| {
                tr.clock.advance(0.2);
                tr.update(0.2);
            };
            for _ in 0..600 {
                step(&mut tr);
            }
            let found: Vec<(u16, String, f64)> = tr
                .trains
                .values()
                .filter(|t| t.state == State::Running && t.target.is_some_and(|x| x > 150.0))
                .filter_map(|t| t.signal_routes.iter().find(|e| e.odo > t.odo + 1.0 && t.eoa > e.odo + 1.0).map(|e| (t.id, e.signal.clone(), e.odo)))
                .collect();
            let mut again = 0;
            for (n, (id, signal, odo)) in found.iter().enumerate() {
                let (id, back) = (*id, if n % 2 == 0 { 1.0 } else { 5.0 }); // m: less and more than PLAYER_BACK
                let mut t = tr.trains.remove(&id).unwrap();
                t.driver = Some(n as u16 + 1);
                let ds = odo + 0.6 - t.odo;
                tr.advance(&mut t, ds);
                let player = t.driver.unwrap();
                let (mut left, mut place) = (back, t.front);
                for &(seg, lo, hi) in &tr.router.tail_of(t.front, &t.trail, t.length) {
                    if left <= hi - lo {
                        place = (seg, hi - left);
                        break;
                    }
                    left -= hi - lo;
                }
                tr.trains.insert(id, t);
                tr.events.clear();
                tr.player_report(id, player, place.0, place.1, 0.0, false);
                let mut told = Vec::new();
                for _ in 0..600 {
                    step(&mut tr);
                    for (kind, d) in std::mem::take(&mut tr.events) {
                        if d.int("trainId") as u16 == id && (kind == msg::ROUTE_SET || kind == msg::ROUTE_CANCEL) && d.str("signal") == signal {
                            told.push(kind);
                        }
                    }
                    if told.contains(&msg::ROUTE_SET) {
                        break;
                    }
                    tr.player_report(id, player, place.0, place.1, 0.0, false);
                }
                assert_eq!(told.first(), Some(&msg::ROUTE_CANCEL), "{name}, train {id}: the used route is taken away");
                again += told.contains(&msg::ROUTE_SET) as usize;
            }
            println!("{name}: {} trains, {again} with the route again", found.len());
            assert!(found.len() >= 5 && again * 4 >= found.len() * 3, "{name}: {again} of {}", found.len());
        }
    }

    /// Routes to a stop with forceOnSight are on sight where the signal has an aspect for that,
    /// with this aspect's speed.
    #[test]
    fn stops_that_ask_for_on_sight() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
        let (Some(map), Some(data)) = (crate::maps::find_export("Hamburg", &dir), crate::maps::find_data("Hamburg", &dir)) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let (mut map, mut data) = (MapData::load(&map).unwrap(), GameData::load(&data).unwrap());
        // the signals' answers as a new export has them: half of them stay at stop
        for (i, s) in map.signals.iter_mut().enumerate() {
            if let Some(p) = s.route_speeds.as_mut() {
                p.on_sight = Some(if i % 2 == 0 { ("H4".into(), Some(20.0)) } else { ("H1".into(), Some(0.0)) });
            }
        }
        // none of its regular trips has such a stop: every fourth one gets some
        for t in data.timetables.values_mut().filter(|t| t.id % 4 == 0) {
            for s in Arc::make_mut(t).stops.iter_mut().skip(2).step_by(2) {
                s.force_on_sight = true;
            }
        }
        let off_map = data.mark_off_map(&map);
        let clock = WorldClock::new(crate::dates::parse_iso("2026-12-21").unwrap(), 12.0 * 60.0, 1.0);
        let mut tr = Traffic::new(Arc::new(map), Arc::new(data), clock, 3, 1, off_map);
        let (mut forced, mut plain, mut stop) = (0, 0, 0);
        for _ in 0..(15 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for (kind, d) in std::mem::take(&mut tr.events) {
                if kind != msg::ROUTE_SET {
                    continue;
                }
                let Some(t) = tr.trains.get(&(d.int("trainId") as u16)) else { continue };
                let Some(e) = t.signal_routes.iter().find(|e| e.signal == d.str("signal")) else { continue };
                let points = t.stop_points();
                let Some(p) = points.iter().find(|p| p.s > e.odo - t.odo).or(points.last()) else { continue };
                let asks = t.stop_at(p.key).force_on_sight;
                let clears = tr.map.signal_index[&e.signal] % 2 == 0;
                assert_eq!(d.int("onSight") == 1, asks && clears, "train {} at {}", t.id, e.signal);
                if asks && clears {
                    assert_eq!(e.speed, Some(e.tt.unwrap_or(20.0).min(20.0)));
                    forced += 1;
                } else if asks {
                    stop += 1;
                } else {
                    plain += 1;
                }
            }
        }
        println!("{forced} routes on sight, {stop} at signals that would stay at stop, {plain} others");
        assert!(forced > 20 && stop > 20 && plain > 100);

        // shuntingMode counts from its stop on, until a stop ends it
        let mut trip = tr.data.timetables.values().find(|t| t.real.len() > 4 && t.stops.iter().all(|s| !s.force_on_sight)).unwrap().as_ref().clone();
        let real = trip.real.clone();
        (trip.stops[real[1]].shunting_mode, trip.stops[real[3]].shunting_mode) = (Some(true), Some(false));
        assert_eq!([0, 1, 2, 3, 4].map(|i| trip.on_sight(i)), [false, true, true, false, false]);
    }

    fn drive_as_the_game(mut tr: Traffic, minutes: usize) -> [usize; 5] {
        const DT: f64 = 0.5;
        let [mut closed, mut turned, mut fast, mut changed, mut waiting] = [0; 5];
        let mut closing: HashMap<u16, f64> = HashMap::new();
        let mut started: HashMap<u16, bool> = HashMap::new(); // its next trip started where it stands: which way round it stood
        for _ in 0..minutes * 120 {
            let before: HashMap<u16, (StopKey, f64, Doors)> =
                tr.trains.values().filter(|t| t.state == State::Dwell).map(|t| (t.id, (t.stop_key(), t.turning_until, t.doors))).collect();
            tr.clock.advance(DT);
            tr.update(DT);
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                if t.doors == Doors::Closing {
                    closing.entry(t.id).or_insert(now);
                } else if let Some(since) = closing.remove(&t.id) {
                    let took = (now - since) * 60.0;
                    assert!((t.door_time - 0.01..=t.door_time + DT + 0.01).contains(&took), "train {}: {took:.1} s, not {}", t.id, t.door_time);
                    closed += 1;
                }
                let left = t.eoa - t.odo;
                if t.state == State::Running && t.speed == 0.0 && t.eoa_is_signal && t.odo > 50.0 && left < 20.0 && t.target.is_none_or(|s| s > left) {
                    assert!(left > SIGNAL_MARGIN - 1.0, "train {} stands {left:.1} m before the signal", t.id);
                    waiting += 1;
                }
                let Some(&(key, turning, doors)) = before.get(&t.id) else { continue };
                if t.state != State::Dwell {
                    started.remove(&t.id);
                } else if t.stop_key().trip > key.trip {
                    started.insert(t.id, t.rear_leads);
                } else if let Some(&rear_leads) = started.get(&t.id) {
                    assert_eq!(t.rear_leads, rear_leads, "train {} ({}) changed its ends after its trip", t.id, t.describe());
                }
                if t.turning_until > turning {
                    let quick = t.stop().unwrap().fast_turn_around;
                    let walk = (t.length / WALK_SPEED).min(if quick { 3.0 } else { f64::INFINITY });
                    assert!(((t.turning_until - t.cab_change_at) * 60.0 - walk - TURN_ACTIVATE).abs() < 0.01, "train {}", t.id);
                    assert!((t.cab_change_at - t.stopped_since.unwrap()) * 60.0 >= TURN_DEACTIVATE - 0.01, "train {}", t.id);
                    turned += 1;
                    fast += quick as usize;
                }
                if t.state == State::Dwell && doors == Doors::Open && t.doors == Doors::Open && t.stop_key().trip > key.trip {
                    let free = t.turning_until.max(t.stopped_since.unwrap());
                    assert!(now >= t.turning_until, "train {} changed its trip before its ends", t.id);
                    assert!(now - free < 2.0 * DT / 60.0, "train {} changed its trip late", t.id);
                    if t.boards_at_stop() {
                        assert!(t.ready_at >= now + MIN_DWELL / 60.0 - 1e-6, "train {} has no time to board", t.id);
                    }
                    changed += 1;
                }
            }
        }
        [closed, turned, fast, changed, waiting]
    }

    #[test]
    fn trains_are_driven_as_by_the_game_berlin() {
        let Some(tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let n = drive_as_the_game(tr, 40);
        assert!(n[0] > 200 && n[1] > 10 && n[3] > 10 && n[4] > 0, "{n:?}");
    }

    #[test]
    fn trains_are_driven_as_by_the_game_hamburg() {
        let Some(tr) = city("Hamburg", 7.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let n = drive_as_the_game(tr, 40);
        assert!(n[0] > 200 && n[1] > 5, "{n:?}");
    }

    /// The routes out of a stop where a train turns only wait for the track, not for the driver
    /// (RouteSection.canSetNextSection); the clients see the turn when the driver changes ends.
    #[test]
    fn turned_trains_get_their_way_out_before_the_driver_walks() {
        for name in ["Hamburg", "Berlin"] {
            let Some(mut tr) = city(name, 7.0 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            let mut seen: HashMap<u16, (Pos, bool)> = HashMap::new();
            let (mut early, mut changed) = (0, 0);
            let mut waits: HashMap<&str, usize> = HashMap::new();
            for _ in 0..(if name == "Berlin" { 15 } else { 40 } * 60 * 2) {
                tr.clock.advance(0.5);
                tr.update(0.5);
                let now = tr.clock.minutes;
                for (id, segment, distance, _, rear_leads) in tr.snapshot() {
                    let t = &tr.trains[&id];
                    let before = seen.insert(id, ((segment, distance), rear_leads));
                    if t.state != State::Dwell {
                        continue;
                    }
                    if t.cab_rear_leads != t.rear_leads {
                        assert!(now < t.cab_change_at + 0.5 / 60.0 + 1e-9, "{name}: train {id} hides its turn");
                        early += t.signal_routes.iter().any(|e| e.odo >= t.odo) as usize;
                        *waits.entry(t.waiting_for.unwrap_or("-")).or_default() += 1;
                    }
                    let Some((at, led)) = before.filter(|b| b.1 != rear_leads) else { continue };
                    assert!(now >= t.cab_change_at && t.turning_until > now, "{name}: train {id} changed ends too soon");
                    let back = tr.rear_end(t).unwrap();
                    assert!(led != t.rear_leads && at.0 == back.0 && (at.1 - back.1).abs() < 0.01, "{name}: train {id} {at:?} {back:?}");
                    changed += 1;
                }
            }
            println!("{name}: {changed} changed ends, routes out before that in {early} steps, the others wait for {waits:?}");
            // Berlin's interlocking has a departure signal delay: its routes come just before the departure
            assert!(changed > 5 && (early > 0) == (name == "Hamburg"), "{name}: {changed} {early} {waits:?}");
        }
    }

    /// A player's train is routed the other way at once too; everyone sees it turn when the
    /// player changes ends.
    #[test]
    fn a_player_changes_ends_when_he_likes() {
        let Some(mut tr) = city("Hamburg", 7.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        for _ in 0..(40 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            let Some(id) = tr.trains.values().find(|t| t.state == State::Dwell && t.turn_pending && !t.is_hidden() && !tr.rear_past_signal(t, 30.0)).map(|t| t.id) else {
                continue;
            };
            assert!(tr.take_over(id, 7).0);
            let (front, led) = (tr.trains[&id].front, tr.trains[&id].rear_leads);
            let shown = |tr: &Traffic| tr.snapshot().into_iter().find(|s| s.0 == id).map(|s| ((s.1, s.2), s.4)).unwrap();
            for _ in 0..(60 * 2) {
                tr.player_report(id, 7, front.0, front.1, 0.0, true);
                tr.clock.advance(0.5);
                tr.update(0.5);
                assert_ne!(tr.trains[&id].rear_leads, led, "routed the other way at once");
                let (at, end) = shown(&tr);
                assert!(at.0 == front.0 && (at.1 - front.1).abs() < 0.01 && end == led, "still in the old cab: {at:?} {front:?}");
            }
            let other = tr.trains[&id].front;
            tr.player_report(id, 7, other.0, other.1, 0.0, true);
            assert_eq!(shown(&tr), (other, !led), "now in the other one");
            tr.player_report(id, 7, front.0, front.1, 0.0, true);
            assert!(tr.hand_back(id, Some(7)));
            let t = &tr.trains[&id];
            assert!(t.cab_rear_leads == led && t.ready_at >= t.turning_until && t.turning_until > tr.clock.minutes, "the AI walks first");
            return;
        }
        panic!("no train changed ends");
    }

    /// Only templates that no day plan uses have stops with fastTurnAround, so set it here.
    #[test]
    fn the_driver_hurries_at_fast_turn_arounds() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        for _ in 0..(20 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            let Some(id) = tr.trains.values().find(|t| t.state == State::Dwell && t.turn_pending).map(|t| t.id) else { continue };
            let mut train = tr.trains.remove(&id).unwrap();
            let (trip, now) = (train.trip_index, tr.clock.minutes);
            let mut timetable = (*train.chain[trip]).clone();
            timetable.stops.iter_mut().for_each(|s| s.fast_turn_around = true);
            train.chain[trip] = Arc::new(timetable);
            assert!(train.length / WALK_SPEED > WALK_FAST && tr.turn_at_stop(&mut train, now));
            assert!(((train.turning_until - train.cab_change_at) * 60.0 - WALK_FAST - TURN_ACTIVATE).abs() < 0.01);
            return;
        }
        panic!("no train changed ends");
    }

    #[test]
    fn doors_take_as_long_as_the_slowest_car() {
        let time = |v: &[&str]| crate::gamedata::door_time(v.iter().copied());
        assert!((time(&["Berlin_HK_A", "Berlin_HK_B"]) - 7.3).abs() < 1e-9);
        assert!((time(&["Hamburg_DT5"]) - 5.733).abs() < 1e-9);
        assert!((time(&["Hamburg_DT5", "Hamburg_DT4"]) - 7.45).abs() < 1e-9);
        assert!((time(&["SomeMod_Car"]) - 7.3).abs() < 1e-9);
        assert!((time(&["Berlin_BR481"]) - 2.0).abs() < 1e-9);
    }

    /// No two routes lock the same crossing, flank or crossing switch at once, unless both
    /// only as protection.
    #[test]
    fn routes_lock_crossings_and_flanks() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        assert!(tr.crossings.counts().0 > 0 && tr.crossings.counts().1 > 0, "{:?}", tr.crossings.counts());
        let (mut checked, mut extra) = (0, 0);
        for _ in 0..(10 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for (seg, list) in tr.all_locks() {
                for (i, a) in list.iter().enumerate() {
                    for b in &list[i + 1..] {
                        let overlap = a.0 < b.1 - 0.01 && b.0 < a.1 - 0.01;
                        assert!(a.2 == b.2 || !overlap || (a.3 && b.3), "trains {} and {} both lock {seg}: {a:?} {b:?}", a.2, b.2);
                        checked += 1;
                    }
                }
            }
            extra += tr.trains.values().map(|t| t.locks.len()).sum::<usize>();
        }
        assert!(checked > 0 && extra > 0, "{checked} {extra}");
        assert!(tr.stats.route_waits.contains_key("flank or crossing locked"), "{:?}", tr.stats.route_waits);
    }

    /// A removed train's routes stay locked for their release time, as the game frees a
    /// destroyed route only then.
    #[test]
    fn removed_trains_keep_their_locks_for_the_release_time() {
        let Some(mut tr) = berlin(20.0 * 60.0 + 30.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut checked = 0;
        for _ in 0..(20 * 60 * 2) {
            let before = tr.gone.len();
            tr.clock.advance(0.5);
            tr.update(0.5);
            if tr.gone.len() > before {
                let h = tr.gone.last().unwrap();
                let (pieces, release, left) = (h.pieces.clone(), h.release, h.left_at.unwrap());
                assert!(release > 0.0 && !pieces.is_empty());
                assert!(tr.held_by_others(&pieces, 0, &[]), "locked right after the removal");
                assert!(tr.all_locks().values().flatten().any(|l| l.2 == GONE));
                while tr.clock.minutes < left + release + 1.0 / 60.0 {
                    tr.clock.advance(0.5);
                    tr.update(0.5);
                }
                assert!(!tr.gone.iter().any(|g| g.left_at == Some(left) && g.pieces == pieces), "freed after the release time");
                checked += 1;
                if checked == 3 {
                    break;
                }
            }
        }
        assert!(checked > 0, "no train removed");
    }

    #[test]
    fn car_draws() {
        let unit = |min, max| Draw::Unit { pool: "Berlin".into(), min, max, step: 2, draws: vec![] };
        let mix = Draw::Pick(vec![("A".into(), 1.0, vec![unit(482, 485)]), ("B".into(), 1.0, vec![unit(538, 639)]), ("C".into(), 0.0, vec![])]);
        let car = Draw::Car { pool: "HOCHBAHN".into(), numbers: vec!["419".into(), "420".into()] };
        let mut rng = StdRng::seed_from_u64(1);
        let mut used = HashSet::new();
        let mut out = Vec::new();
        draw_list(&[mix.clone(), mix.clone(), car.clone(), car.clone(), car.clone()], &mut rng, &mut used, &mut out);
        let keys: Vec<&str> = out.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(keys, ["pick", "unit", "pick", "unit", "car:HOCHBAHN", "car:HOCHBAHN", "car:HOCHBAHN"]);
        assert_ne!(out[4].value, out[5].value, "free numbers first");
        assert!(["419", "420"].contains(&out[6].value.as_str()), "any number when none is free");

        // 2 + 51 units: all different, and type A only while it has free numbers
        let (mut used, mut out) = (HashSet::new(), Vec::new());
        for _ in 0..53 {
            draw_list(std::slice::from_ref(&mix), &mut rng, &mut used, &mut out);
        }
        let numbers: HashSet<&str> = out.iter().filter(|d| d.key == "unit").map(|d| d.value.as_str()).collect();
        assert_eq!(numbers.len(), 53);
        assert_eq!(out.iter().filter(|d| d.value == "A").count(), 2);
        for pair in out.chunks(2) {
            let number: i64 = pair[1].value.parse().unwrap();
            assert!(number % 2 == 0 && if pair[0].value == "A" { number < 486 } else { number >= 538 });
        }
    }
    /// Players at an end station, with the switches as their games have them: set by the routes
    /// the server sends, and by nothing else.
    struct ShortStop {
        tr: Traffic,
        switches: Switches,
        id: u16,
        at: Pos, // where the player's cab is
        set: Vec<String>, // signals of the train's routes
    }

    impl ShortStop {
        fn step(&mut self) {
            self.tr.clock.advance(0.5);
            self.tr.update(0.5);
            for (kind, d) in std::mem::take(&mut self.tr.events) {
                if kind == msg::ROUTE_SET {
                    let signal = &self.tr.map.signals[self.tr.map.signal_index[d.str("signal")]];
                    self.switches.set_path(&signal.routes[d.int("route") as usize - 1].segments);
                    if d.int("trainId") == self.id as i64 {
                        self.set.push(signal.name.clone().unwrap_or_default());
                    }
                }
            }
            assert_eq!(self.tr.check_overlaps(), vec![], "{}", self.tr.clock);
        }

        fn train(&self) -> &Train {
            &self.tr.trains[&self.id]
        }

        /// The player stands in the cab for a while.
        fn stand(&mut self, player: u16, seconds: f64) {
            for _ in 0..(seconds * 2.0) as usize {
                self.tr.player_report(self.id, player, self.at.0, self.at.1, 0.0, false);
                self.step();
            }
        }

        /// The player walks to the other cab.
        fn change_ends(&mut self) {
            let t = self.train();
            self.at = if t.cab_rear_leads == t.rear_leads { self.tr.rear_end(t).unwrap() } else { t.front };
        }

        /// A player's game on the Gesamt map: into the platform, `short` metres before its stop point.
        fn new(station: &str, platform: &str, short: f64) -> Option<ShortStop> {
            let mut tr = city("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 15.5 * 60.0)?;
            tr.idle_takeover = 0.0;
            tr.wrong_way_take_back = 60.0;
            let switches = Switches::new(tr.map.clone());
            let mut s = ShortStop { tr, switches, id: 0, at: (0, 0.0), set: vec![] };
            let mut seen = HashSet::new();
            for _ in 0..(90 * 60 * 2) {
                s.step();
                let comes = |t: &&Train| {
                    let mut stops = t.chain.iter().skip(t.trip_index).take(2).enumerate().flat_map(|(i, trip)| (if i == 0 { t.stop_index + 1 } else { 0 }..trip.real.len()).map(|k| trip.real_stop(k)));
                    // (the siding is asked for by its number, the terminus may get either)
                    stops.by_ref().take(3).any(|x| x.station == station && (station == "HMS" || x.platform.as_deref() == Some(platform)))
                };
                let free = |t: &&Train| t.state == State::Dwell && t.driver.is_none() && !t.is_hidden() && !t.turn_pending && !seen.contains(&t.id);
                let Some(id) = s.tr.trains.values().filter(free).find(comes).map(|t| t.id) else { continue };
                seen.insert(id);
                if !s.tr.take_over(id, 7).0 {
                    continue;
                }
                s.id = id;
                if s.drive_in(station, platform, short) {
                    s.set.clear();
                    return Some(s);
                }
                s.tr.hand_back(id, Some(7));
            }
            panic!("no train to {station}/{platform}");
        }

        fn drive_in(&mut self, station: &str, platform: &str, short: f64) -> bool {
            let mut v = 0.0f64;
            for _ in 0..(12 * 60 * 2) {
                let Some(t) = self.tr.trains.get(&self.id).filter(|t| t.driver == Some(7)) else { return false };
                let here = t.stop().is_some_and(|x| x.station == station) && t.leg.as_ref().is_some_and(|l| l.platform == platform);
                let before = if here { short } else { 0.0 };
                let way = t.target.unwrap_or(0.0) - before;
                if here && way < 0.1 {
                    self.at = t.front;
                    self.stand(7, 0.5);
                    return true;
                }
                if t.state == State::Dwell && t.turn_pending {
                    return false; // the other platform
                }
                let waits = t.state == State::Dwell && self.tr.clock.minutes < t.depart_at;
                let goal = if waits { 0.0 } else { way.min(if t.eoa - t.odo < t.target.unwrap() - 0.5 { t.eoa - t.odo - 1.0 } else { way }).max(0.0) };
                v = (v + 0.35).min(12.0).min((1.2 * goal).sqrt());
                let ds = (v * 0.5).max(0.05).min(goal);
                let at = self.tr.pos_at(t, ds).unwrap();
                self.tr.player_report(self.id, 7, at.0, at.1, if ds < 0.02 { 0.0 } else { v }, false);
                self.step();
            }
            false
        }

        /// The player drives out of HMS as soon as the signal allows it, where the switches in
        /// their game lead: the track they get to.
        fn drive_out(&mut self, player: u16) -> SegId {
            self.at = self.train().front;
            let mut v = 0.0f64;
            for _ in 0..(15 * 60 * 2) {
                let t = self.train();
                assert_eq!(t.driver, Some(player));
                if v > 0.0 || self.tr.clock.minutes >= t.depart_at && t.eoa - t.odo > 100.0 {
                    v = (v + 0.35).min(8.0);
                }
                self.at.1 += v * 0.5;
                while self.at.1 > self.tr.router.length(self.at.0) {
                    self.at.1 -= self.tr.router.length(self.at.0);
                    let switches = if self.at.0 == 351 { &self.switches } else { &self.tr.switches };
                    self.at.0 = switches.next(self.at.0).unwrap();
                }
                self.tr.player_report(self.id, player, self.at.0, self.at.1, v, false);
                self.step();
                assert!(self.tr.offences.is_empty(), "{:?}", self.tr.offences);
                if [365, 280].contains(&self.at.0) {
                    return self.at.0;
                }
            }
            panic!("train {} never left: {:?}", self.id, self.train().waiting_for);
        }

        /// The AI has the train: until it can be taken over, at most `seconds`.
        fn taken_over(&mut self, player: u16, seconds: usize) -> bool {
            for _ in 0..seconds * 2 {
                self.step();
                let t = self.train();
                if t.doors != Doors::Closing && self.tr.take_over(self.id, player).0 {
                    self.tr.offences.clear();
                    return true;
                }
            }
            false
        }
    }

    const RIGHT_TRACK: SegId = 365; // from HMS towards PB; 280 is the one the trains come in on

    /// A player stops at HMS/2 before the whole train is past the exit signal, and hands it back.
    /// The way out can't be set from there: the switches of the clients would still lead to the
    /// track it came in on. So it moves up to its stop point first, and the next player gets out.
    #[test]
    fn trains_left_past_their_exit_signal_move_up() {
        // handed back while the track is still set as it came in, after the server turned the
        // train, and after its player changed ends
        for (short, stands, other_cab) in [(12.0, 4.0, false), (12.0, 20.0, false), (12.0, 20.0, true), (28.0, 60.0, true), (28.0, 20.0, false)] {
            let Some(mut s) = ShortStop::new("HMS", "2", short) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            let what = format!("{short} m short, left after {stands} s, other cab {other_cab}");
            let arrived = s.at;
            s.stand(7, stands);
            if other_cab {
                s.change_ends();
                s.stand(7, 20.0);
            }
            assert_eq!(s.train().state, State::Dwell, "{what}");
            assert!(s.set.is_empty(), "{what}: no way out from where it stands");
            assert!(s.tr.hand_back(s.id, Some(7)));
            let mut shown = vec![];
            for _ in 0..120 {
                s.step();
                let (_, seg, d, _, rear) = s.tr.snapshot().into_iter().find(|x| x.0 == s.id).unwrap();
                if s.train().moving_up.is_some() {
                    shown.push((seg, d, rear));
                    assert_ne!(s.train().doors, Doors::Open, "{what}");
                    assert!(!s.tr.take_over(s.id, 8).0, "{what}: not while it moves");
                }
            }
            // for the clients it moves up the way it came, by what it stopped short
            assert!(shown.len() >= (short / MOVE_UP_SPEED) as usize * 2, "{what}: {}", shown.len());
            assert!(shown.iter().all(|x| x.0 == arrived.0 && (x.1 - arrived.1 - short).abs() < 0.2), "{what}: {arrived:?} {:?}", shown[0]);
            assert_eq!(s.tr.stats.moved_up, 1);
            assert!(s.taken_over(8, 60), "{what}");
            assert_eq!(s.drive_out(8), RIGHT_TRACK, "{what}");
            assert!(s.set.iter().any(|x| x == "HMS#A2"), "{what}");
        }
    }

    /// One that stopped before its exit signal, or at its stop point, stays where it is.
    #[test]
    fn trains_left_before_their_exit_signal_stay() {
        for short in [0.0, 6.0] {
            let Some(mut s) = ShortStop::new("HMS", "2", short) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            s.stand(7, 20.0);
            s.tr.hand_back(s.id, Some(7));
            assert!(s.taken_over(8, 60));
            assert_eq!(s.tr.stats.moved_up, 0);
            assert_eq!(s.drive_out(8), RIGHT_TRACK, "{short} m short");
        }
    }

    /// Another train stands where it would move up to: it waits, and nobody gets it meanwhile.
    #[test]
    fn trains_move_up_when_the_track_is_free() {
        let Some(mut s) = ShortStop::new("HMS", "2", 12.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let other = *s.tr.trains.keys().find(|&&id| id != s.id).unwrap();
        let mut t = s.tr.trains.remove(&other).unwrap();
        (t.front, t.trail, t.route, t.length) = ((s.at.0, s.at.1 + 8.0), vec![s.at.0], vec![s.at.0], 6.0);
        (t.state, t.driver, t.parked) = (State::Dwell, Some(99), true);
        (t.report, t.report_new) = (None, false);
        s.tr.cancel_all_routes(&mut t);
        t.held.clear();
        t.reserved.clear();
        t.locks.clear();
        s.tr.trains.insert(other, t);
        s.stand(7, 20.0);
        s.tr.hand_back(s.id, Some(7));
        assert!(!s.taken_over(8, 120));
        assert_eq!(s.tr.stats.moved_up, 0);
        assert!(s.set.is_empty());
        s.tr.trains.remove(&other);
        assert!(s.taken_over(8, 90));
        assert_eq!(s.tr.stats.moved_up, 1);
        assert_eq!(s.drive_out(8), RIGHT_TRACK);
    }

    /// Who keeps such a train gets no way out either, before it stands before the signal: their
    /// game puts it back there when they change ends, or they move up in the cab they came in with.
    #[test]
    fn kept_trains_get_their_way_out_before_their_exit_signal() {
        for put_back in [true, false] {
            let Some(mut s) = ShortStop::new("HMS", "2", 12.0) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            s.stand(7, 5.0);
            assert_eq!(s.train().state, State::Dwell);
            if put_back {
                s.stand(7, 40.0);
                assert!(s.train().turn_pending, "they may still move up");
                s.change_ends();
            } else {
                while s.train().state == State::Dwell {
                    s.stand(7, 1.0); // until it is due
                }
            }
            s.stand(7, 30.0);
            let exit = s.train().exit_behind.expect("it stands past the signal");
            assert!(s.set.is_empty(), "put back {put_back}: {:?}", s.set);
            if put_back {
                let t = s.train();
                let d = t.odo - exit + 5.0;
                let tail = s.tr.router.tail_of(t.front, &t.trail, d);
                let &(seg, lo, _) = tail.last().unwrap();
                s.at = (seg, lo);
            } else {
                for _ in 0..12 {
                    s.at.1 += 1.0;
                    s.tr.player_report(s.id, 7, s.at.0, s.at.1, 1.0, false);
                    s.step();
                }
            }
            s.stand(7, 5.0);
            assert!(s.train().exit_behind.is_none(), "put back {put_back}");
            assert!(s.tr.offences.is_empty(), "{:?}", s.tr.offences);
            if !put_back {
                s.change_ends();
                s.stand(7, 5.0);
            }
            let front = s.train().front;
            assert!(front.0 == s.at.0 && (front.1 - s.at.1).abs() < 0.2, "put back {put_back}: {front:?} {:?}", s.at);
            assert_eq!(s.drive_out(7), RIGHT_TRACK, "put back {put_back}");
        }
    }

    /// In a long siding a train has made its stop once all of it is in there, as in the game:
    /// its player changes ends there and drives on, or the AI does.
    #[test]
    fn trains_far_from_the_stop_point_of_a_siding_go_on() {
        for (short, kept) in [(20.0, true), (60.0, true), (110.0, true), (60.0, false), (110.0, false)] {
            let Some(mut s) = ShortStop::new("PB", "4", short) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            s.stand(7, 5.0);
            assert_eq!(s.train().state, State::Dwell, "{short} m short: it has made its stop");
            let mut t = s.tr.trains.remove(&s.id).unwrap();
            if short > PLAYER_STOP_TOLERANCE {
                let (state, eoa) = (t.state, t.eoa);
                (t.state, t.eoa) = (State::Running, t.odo + 5.0);
                assert!(!s.tr.is_at_stop(&t), "{short} m short: it may be waiting at a signal");
                (t.state, t.eoa) = (state, eoa);
            }
            if short == 110.0 {
                // 225 m of track, a train of 94 m: all of it is in there up to 130 m before the stop point
                let front = t.front;
                for (further, all_in) in [(15.0, true), (25.0, false)] {
                    (t.front.1, t.target) = (front.1 - further, Some(short + further));
                    t.eoa = t.odo + short + further;
                    assert_eq!(s.tr.is_at_stop(&t), all_in, "{further} m before {front:?}");
                }
                (t.front, t.target, t.eoa) = (front, Some(short), t.odo + short);
            }
            s.tr.trains.insert(s.id, t);
            if kept {
                s.stand(7, 15.0);
                assert!(short < PLAYER_STOP_TOLERANCE || s.train().turn_pending || s.tr.clock.minutes >= s.train().depart_at, "{short} m short: they may still drive on");
                s.change_ends();
            } else {
                s.tr.hand_back(s.id, Some(7));
            }
            for _ in 0..(12 * 60 * 2) {
                if kept {
                    s.tr.player_report(s.id, 7, s.at.0, s.at.1, 0.0, false);
                }
                s.step();
                if s.set.iter().any(|x| x == "PB#K4") {
                    break;
                }
            }
            assert!(s.set.iter().any(|x| x == "PB#K4"), "{short} m short, kept {kept}: {:?}", s.train().waiting_for);
            assert_eq!(s.tr.stats.moved_up, 0);
        }
    }

    /// The platforms of the maps are where the trains stop, so the game's rule holds there.
    #[test]
    fn trains_at_their_stop_points_are_at_the_platform() {
        for name in ["Berlin", "Hamburg", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(mut tr) = city(name, 15.5 * 60.0) else {
                println!("SKIP: no {name} data");
                continue;
            };
            let mut seen = HashMap::new();
            for _ in 0..(12 * 60) {
                tr.clock.advance(1.0);
                tr.update(1.0);
                let stopped: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Running && t.target.is_some_and(|x| x < 60.0) && t.speed > 0.0).map(|t| t.id).collect();
                for id in stopped {
                    let mut t = tr.trains.remove(&id).unwrap();
                    let (front, route, trail, odo) = (t.front, t.route.clone(), t.trail.clone(), t.odo);
                    let left = t.target.unwrap();
                    // as if it stood at its stop point, which it takes to be 10 m further on
                    let mut trail_there = trail.clone();
                    let mut d = front.1 + left;
                    for (i, &seg) in route.iter().enumerate() {
                        if i > 0 {
                            trail_there.push(seg);
                        }
                        t.front = (seg, d.min(tr.router.length(seg)));
                        if d <= tr.router.length(seg) {
                            break;
                        }
                        d -= tr.router.length(seg);
                    }
                    t.trail = trail_there;
                    t.target = Some(10.0);
                    let leg = t.leg.as_ref().unwrap().platform.clone();
                    let place = format!("{}/{leg}", t.stop().unwrap().station);
                    seen.insert(place, tr.is_at_stop(&t));
                    (t.front, t.route, t.trail, t.odo, t.target) = (front, route, trail, odo, Some(left));
                    tr.trains.insert(id, t);
                }
            }
            let not: Vec<&String> = seen.iter().filter(|x| !x.1).map(|x| x.0).collect();
            println!("{name}: {} platforms, not at the platform: {not:?}", seen.len());
            assert!(seen.len() > 20 && not.is_empty(), "{name}: {not:?} of {}", seen.len());
        }
    }
}
