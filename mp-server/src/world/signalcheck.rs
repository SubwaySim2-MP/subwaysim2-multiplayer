//! Does every signal on a train's way clear for its driver?
//!
//! AI trains follow the server's own model and never look at a signal, so a signal that stays at
//! stop only shows to a player. This check looks at what the clients are told: from the
//! ROUTE_SET / ROUTE_CANCEL messages it works out, by the game's rules, what each main signal
//! shows when the train gets there:
//!   * the signal a route starts at shows the route's aspect (RouteSection.onRouteSet);
//!   * a main signal on the route's way is told of the route too, and clears if it can;
//!   * the signal a route ends at isn't told: it stays at stop until a route starts there;
//!   * a signal no route covers stays as it is.
//!
//! A train's routes also have to follow one another: each starts where the last one ended.
//!
//! `check_map` drives every different run of a map's day plans alone over the empty map (then no
//! signal has a reason to stay at stop), and `Watcher` can look at any traffic.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mp_proto::{msg, Data};

use crate::gamedata::{GameData, Timetable};
use crate::mapdata::MapData;
use crate::world::clock::WorldClock;
use crate::world::traffic::{State, Traffic, Train, NO_WAY};

/// s simulated per step
const STEP: f64 = 0.5;
/// minutes a train may stand for no reason on an empty map
const HELD_LIMIT: f64 = 5.0;
/// minutes before a departure from which a standing train is watched again: what lies between is skipped
const SKIP_UNTIL: f64 = 6.0;
/// minutes before its first departure a run starts (trains appear 1.5 to 0.5 min before)
const START_BEFORE: f64 = 1.4;
/// stops of the next trip a run goes on to: the way out after turning, over the next routes
const STOPS_OF_NEXT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// a route ends at the signal and none starts there
    RouteEnds,
    /// no route comes near it
    NoRoute,
    /// its route shows an aspect that is a stop
    ShowsStop,
    /// it is on the way of a route but has only stop aspects
    CannotClear,
    /// the train's route doesn't start where the one before ended
    NotLinked,
    /// the train stands before it, with nothing in its way
    Held,
}

impl Kind {
    pub fn text(self) -> &'static str {
        match self {
            Kind::RouteEnds => "at stop: a route ends there and none goes on",
            Kind::NoRoute => "at stop: no route covers it",
            Kind::ShowsStop => "at stop: its route shows a stop aspect",
            Kind::CannotClear => "at stop: on a route's way, but it can only show stop",
            Kind::NotLinked => "a route starts there, but the one before ended elsewhere",
            Kind::Held => "the train gets no further, although the line is empty",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub times: usize,
    /// the first train it happened to
    pub example: String,
}

/// A route as a client has it.
struct Shown {
    signal: usize,
    target: Option<usize>,
    /// main signals on its way
    along: Vec<usize>,
    stop: bool,
    /// the train has passed the signal it starts at
    entered: bool,
}

#[derive(Default)]
struct Watched {
    odo: f64,
    rear_leads: bool,
    routes: Vec<Shown>,
    /// where its last route ended; None: none yet, or the train has turned
    last_target: Option<usize>,
}

impl Watched {
    /// A train that has turned: what was on its way was for the other direction.
    fn turn(&mut self, train: &Train) {
        if self.rear_leads != train.rear_leads {
            self.rear_leads = train.rear_leads;
            self.routes.clear();
            self.last_target = None;
        }
    }
}

/// Follows the trains of a Traffic and its messages to the clients.
#[derive(Default)]
pub struct Watcher {
    trains: HashMap<u16, Watched>,
    pub findings: BTreeMap<(usize, Kind), Finding>,
    /// signals a train passed, that could have stopped it
    pub signals: HashSet<usize>,
    pub passed: usize,
    /// what the run is, for the findings
    run: String,
}

impl Watcher {
    /// After each update, with the events it brought.
    pub fn observe(&mut self, traffic: &Traffic, events: &[(u8, Data)]) {
        for (kind, d) in events {
            let id = d.int("trainId") as u16;
            match *kind {
                // (TRAIN_SPAWN for a train that is there: coupled or split, it keeps its routes)
                msg::TRAIN_REMOVE => {
                    self.trains.remove(&id);
                }
                msg::ROUTE_SET => self.route_set(traffic, id, d),
                msg::ROUTE_CANCEL => {
                    let signal = traffic.map.signal_index.get(d.str("signal"));
                    let watched = self.trains.entry(id).or_default();
                    if let Some(i) = watched.routes.iter().position(|r| !r.entered && Some(&r.signal) == signal) {
                        watched.last_target = Some(watched.routes[i].signal); // another one may start there
                        watched.routes.truncate(i); // those behind it go too
                    }
                }
                _ => {}
            }
        }
        for train in traffic.trains.values().filter(|t| t.state != State::Pending) {
            let watched = self.trains.entry(train.id).or_default();
            watched.turn(train);
            let metres = train.odo - std::mem::replace(&mut watched.odo, train.odo);
            if metres > 0.0 {
                self.pass(traffic, train, metres);
            }
        }
    }

    fn find(&mut self, traffic: &Traffic, train: &Train, signal: usize, kind: Kind, more: &str) {
        self.findings.entry((signal, kind)).and_modify(|f| f.times += 1).or_insert_with(|| Finding {
            times: 1,
            example: format!("{}{} {}{more}", self.run, traffic.clock, place(train)),
        });
    }

    fn route_set(&mut self, traffic: &Traffic, id: u16, d: &Data) {
        let Some(&signal) = traffic.map.signal_index.get(d.str("signal")) else { return };
        let Some(train) = traffic.trains.get(&id) else { return };
        let sig = &traffic.map.signals[signal];
        let index = d.int("route") as usize;
        let target = traffic.map.signal_index.get(d.str("target")).copied();
        let section = traffic.layout.signal_speeds.signals_on_route(signal, index);
        // the interlocking's aspect for it: the message names the interlocking route
        let entry = train.signal_routes.iter().rev().find(|e| e.signal == sig.id);
        let aspect = entry.and_then(|e| e.aspect.as_ref()).and_then(|c| c.aspect.as_deref());
        let shown = traffic.layout.signal_speeds.shown_aspect(sig, index, &section, aspect, d.int("onSight") & 1 == 1);
        let stop = shown.is_some_and(|a| sig.is_stop_aspect(a));
        let along = section.into_iter().filter(|&s| traffic.map.signals[s].main).collect();

        let watched = self.trains.entry(id).or_default();
        watched.turn(train); // it may have turned in this very step
        let new = Shown { signal, target, along, stop, entered: false };
        // the same route again: its signal shows another aspect now
        if let Some(old) = watched.routes.iter_mut().find(|r| !r.entered && r.signal == signal) {
            let relinked = old.target != new.target;
            *old = new;
            if relinked {
                watched.last_target = target;
            }
            return;
        }
        watched.routes.push(new);
        let before = std::mem::replace(&mut watched.last_target, target);
        if before.is_some_and(|b| b != signal) {
            let ended = name_of(traffic, before.unwrap());
            self.find(traffic, train, signal, Kind::NotLinked, &format!(", ended at {ended}"));
        }
    }

    /// The front of the train ran over the last `metres` of its way.
    fn pass(&mut self, traffic: &Traffic, train: &Train, metres: f64) {
        for (seg, lo, hi) in traffic.router.tail_of(train.front, &train.trail, metres).into_iter().rev() {
            for &s in traffic.map.signals_by_segment.get(&seg).map_or(&[][..], |v| v) {
                let sig = &traffic.map.signals[s];
                if !sig.main || sig.distance <= lo || sig.distance > hi {
                    continue;
                }
                let watched = self.trains.get_mut(&train.id).unwrap();
                let kind = if let Some(i) = watched.routes.iter().position(|r| !r.entered && r.signal == s) {
                    watched.routes[i].entered = true;
                    watched.routes.drain(..i); // behind it
                    watched.routes[0].stop.then_some(Kind::ShowsStop)
                } else if watched.routes.iter().any(|r| r.entered && r.along.contains(&s)) {
                    (!sig.can_show_proceed()).then_some(Kind::CannotClear)
                } else if watched.routes.iter().any(|r| r.entered && r.target == Some(s)) {
                    Some(Kind::RouteEnds)
                } else {
                    Some(Kind::NoRoute)
                };
                if !sig.can_show_stop() {
                    continue;
                }
                self.signals.insert(s);
                self.passed += 1;
                // the aim point of some stops is just past the signal: the train stands there
                let stops_here = train.target.is_some_and(|t| t < 1.0) && hi - sig.distance < 1.0;
                if let Some(kind) = kind.filter(|_| !stops_here) {
                    self.find(traffic, train, s, kind, "");
                }
            }
        }
    }

    fn merge(&mut self, other: Watcher) {
        for (key, f) in other.findings {
            self.findings.entry(key)
                .and_modify(|mine| {
                    mine.times += f.times;
                    if f.example < mine.example {
                        mine.example = f.example.clone(); // always the same one; regular runs first
                    }
                })
                .or_insert(f);
        }
        self.signals.extend(other.signals);
        self.passed += other.passed;
    }

    /// One line per signal and kind.
    pub fn report(&self, map: &MapData) -> Vec<String> {
        self.findings
            .iter()
            .map(|(&(signal, kind), f)| {
                let s = &map.signals[signal];
                format!(
                    "{} ({}, segment {} at {:.0} m, {}): {} ({}x, e.g. {})",
                    s.name.as_deref().unwrap_or("?"),
                    s.cls.as_deref().unwrap_or("?"),
                    s.segment.unwrap_or(0),
                    s.distance,
                    s.id,
                    kind.text(),
                    f.times,
                    f.example
                )
            })
            .collect()
    }
}

fn name_of(traffic: &Traffic, signal: usize) -> String {
    let s = &traffic.map.signals[signal];
    format!("{} ({})", s.name.as_deref().unwrap_or("?"), s.id)
}

/// "U3 14:32 BA->BK, RD/1 -> BW/1"
fn place(train: &Train) -> String {
    let at = |i: usize| {
        let stop = train.trip()?.real.get(i).map(|&k| &train.trip().unwrap().stops[k])?;
        Some(format!("{}/{}", stop.station, stop.platform.as_deref().unwrap_or("?")))
    };
    let next = if train.state == State::Dwell { train.stop_index + 1 } else { train.stop_index };
    let from = next.checked_sub(1).and_then(at).unwrap_or("-".into());
    format!("{}, {from} -> {}", train.describe(), at(next).unwrap_or("-".into()))
}

/// Trips one train runs in a row, watched from a stop of the first one to a stop of the last.
struct Run {
    chain: Vec<Arc<Timetable>>,
    /// indexes into `real`
    from: usize,
    until: (usize, usize),
    /// "BA/2 for BA/1", a run over an alternative platform at this stop of the first trip
    other_platform: Option<(usize, String)>,
}

#[derive(Default)]
pub struct Report {
    pub watcher: Watcher,
    pub runs: usize,
    pub runs_over_other_platforms: usize,
    /// alternative platforms the game drops: no way there in the trip's direction
    pub dropped_platforms: Vec<String>,
    /// runs the map's own timetable leads nowhere: the train stands there in the game too, so
    /// nothing on their way counts
    pub dead_ends: Vec<String>,
    /// runs that found no place or no way to a stop
    pub not_run: Vec<String>,
}

/// What decides a trip's way and routes, stop by stop.
fn way_of(trip: &Timetable, i: usize) -> String {
    let s = trip.real_stop(i);
    format!("{}/{:?} {:?} {} {} {} {:?} {:?}", s.station, s.platform, s.via, s.turn_around, trip.on_sight(i), trip.passes(i), s.direction, s.speed_limit)
}

/// The different runs of all day plans: every trip with the start of the one after it, and a
/// short run over every alternative platform.
fn runs_of(data: &GameData, density: i64) -> (Vec<Run>, Vec<Run>) {
    let monday = 20_000 - (20_000 + 3) % 7; // any: days without a dated plan go by the weekday
    let mut days: Vec<i64> = (monday..monday + 7).collect();
    if let Some((first, last)) = data.calendar_range() {
        days.extend(first..=last);
    }
    let (mut plans, mut seen, mut seen_alt) = (HashSet::new(), HashSet::new(), HashSet::new());
    let (mut runs, mut others) = (Vec::new(), Vec::new());
    for day in days {
        let trips: Vec<Arc<Timetable>> =
            data.trips_for(day).into_iter().filter(|t| t.runs_at_density(density) && !t.real.is_empty()).collect();
        if !plans.insert(trips.iter().map(|t| t.id).collect::<Vec<_>>()) {
            continue;
        }
        for chain in data.circulations(&trips) {
            for (k, trip) in chain.iter().enumerate() {
                let next = chain.get(k + 1);
                let n = trip.real.len();
                if n < 2 && next.is_none() {
                    continue;
                }
                let ways: Vec<String> = (0..n).map(|i| way_of(trip, i)).collect();
                let on: Vec<String> = next.map_or(vec![], |t| (0..t.real.len().min(STOPS_OF_NEXT)).map(|i| way_of(t, i)).collect());
                let chain: Vec<Arc<Timetable>> = std::iter::once(trip).chain(next).cloned().collect();
                let end = next.map_or((0, n - 1), |t| (1, t.real.len().min(STOPS_OF_NEXT) - 1));
                if seen.insert((ways.clone(), on.clone())) {
                    runs.push(Run { chain: chain.clone(), from: 0, until: end, other_platform: None });
                }
                for i in 0..n {
                    for platform in &trip.real_stop(i).alt_platforms {
                        let from = i.saturating_sub(1);
                        let after = if i + 1 < n { vec![ways[i + 1].clone()] } else { on.clone() };
                        if !seen_alt.insert((ways[from].clone(), ways[i].clone(), platform.clone(), after)) {
                            continue;
                        }
                        let mut chain = chain.clone();
                        let regular = trip.real_stop(i).platform.clone();
                        to_platform(&mut chain[0], i, platform);
                        let until = if i + 1 < n { (0, i + 1) } else { end };
                        let station = &trip.real_stop(i).station;
                        let other = format!("{station}/{platform} for {station}/{}", regular.as_deref().unwrap_or("?"));
                        others.push(Run { chain, from, until, other_platform: Some((i, other)) });
                    }
                }
            }
        }
    }
    (runs, others)
}

fn to_platform(trip: &mut Arc<Timetable>, i: usize, platform: &str) {
    let mut other = trip.as_ref().clone();
    let stop = other.real[i];
    other.stops[stop].platform = Some(platform.to_string());
    other.stops[stop].alt_platforms.clear();
    *trip = Arc::new(other);
}

/// Has the stop's platform a way from the stop before in the direction the trip runs? The game
/// drops an alternative platform without one (ControlCenterTrip.updateAlternativePlatform).
fn is_offered(traffic: &Traffic, trip: &Timetable, i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let Some(directions) = traffic.stop_directions(trip) else { return true };
    let at = |i: usize, turned: bool| {
        let (stop, d) = (trip.real_stop(i), directions[trip.real[i]]);
        traffic.router.stop_position(&stop.station, stop.platform.as_deref()?, if turned { 3 - d } else { d }, None)
    };
    let (Some(from), Some(to)) = (at(i - 1, trip.real_stop(i - 1).turn_around), at(i, false)) else { return false };
    traffic.router.path(from, to).is_some_and(|(_, way)| !traffic.router.passes_dead_end(from, to, &way))
}

/// What came of a run.
enum Outcome {
    Driven,
    /// the game wouldn't drive it, its other platform is dropped
    Dropped,
    /// the timetable leads nowhere
    DeadEnd(String),
}

/// Drives one run. Err: it could not be driven to its end.
fn drive(map: &Arc<MapData>, data: &Arc<GameData>, run: &Run, watcher: &mut Watcher) -> Result<Outcome, String> {
    const DAY: i64 = 1; // trips after midnight, or starting before it, stay above 0
    let first = &run.chain[0];
    watcher.run = run.other_platform.as_ref().map_or(String::new(), |(_, p)| format!("[{p}] "));
    let starts = DAY as f64 * 1440.0 + first.real_time(run.from);
    let clock = WorldClock::new(20_000, starts - START_BEFORE, 1.0);
    let mut traffic = Traffic::new(map.clone(), data.clone(), clock, 3, 1, vec![]);
    if run.other_platform.as_ref().is_some_and(|(i, _)| !is_offered(&traffic, first, *i)) {
        return Ok(Outcome::Dropped);
    }
    let id = traffic.run_only(run.chain.clone(), DAY, run.from);
    let mut was = String::new();
    loop {
        traffic.clock.advance(STEP);
        traffic.update(STEP);
        let events = std::mem::take(&mut traffic.events);
        watcher.observe(&traffic, &events);
        let now = traffic.clock.minutes;
        let Some(train) = traffic.trains.get(&id) else {
            if was.is_empty() {
                if traffic.pending.is_empty() || now > starts + 1.0 {
                    return Err(format!("{} {}: finds no place", first.line, way_of(first, run.from)));
                }
                continue;
            }
            let ended = traffic.stats.finished > 0 && traffic.stats.unroutable == 0;
            return if ended { Ok(Outcome::Driven) } else { Err(format!("{was}: gone before its end")) };
        };
        let at = train.stop_key();
        if train.state == State::Dwell && (at.trip, at.real) >= run.until {
            return Ok(Outcome::Driven);
        }
        was = place(train);
        let waits = match train.state {
            State::Dwell => now - train.depart_at.max(train.ready_at),
            _ => train.stopped_since.map_or(0.0, |since| now - since),
        };
        if waits > HELD_LIMIT {
            let why = train.waiting_for.unwrap_or("no reason given");
            if why == NO_WAY {
                return Ok(Outcome::DeadEnd(was));
            }
            return match traffic.next_main_signal(train) {
                Some(signal) => {
                    watcher.find(&traffic, train, signal, Kind::Held, &format!(", {why}"));
                    Ok(Outcome::Driven)
                }
                None => Err(format!("{was}: stands there, {why}")),
            };
        }
        if train.state == State::Dwell && train.depart_at - now > SKIP_UNTIL + 1.0 && train.stopped_since.is_some_and(|s| now - s > 2.0) {
            traffic.clock.minutes = train.depart_at - SKIP_UNTIL;
        }
    }
}

/// Drives all runs of a map, `threads` at a time.
pub fn check_map(map: Arc<MapData>, data: Arc<GameData>, density: i64, threads: usize) -> Report {
    let (runs, others) = runs_of(&data, density);
    let mut report = Report { runs: runs.len(), runs_over_other_platforms: others.len(), ..Report::default() };
    let all: Vec<Run> = runs.into_iter().chain(others).collect();
    let next = AtomicUsize::new(0);
    let results = Mutex::new((Watcher::default(), Vec::new(), Vec::new(), Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..threads.clamp(1, all.len().max(1)) {
            scope.spawn(|| {
                let (mut watcher, mut failed, mut dropped, mut dead_ends) = (Watcher::default(), Vec::new(), Vec::new(), Vec::new());
                while let Some(run) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut seen = Watcher::default();
                    match drive(&map, &data, run, &mut seen) {
                        Ok(Outcome::Driven) => {}
                        Ok(Outcome::Dropped) => dropped.extend(run.other_platform.iter().map(|p| p.1.clone())),
                        Ok(Outcome::DeadEnd(place)) => {
                            dead_ends.push(place);
                            continue;
                        }
                        Err(e) => failed.push(e),
                    }
                    watcher.merge(seen);
                }
                let mut results = results.lock().unwrap();
                results.0.merge(watcher);
                results.1.extend(failed);
                results.2.extend(dropped);
                results.3.extend(dead_ends);
            });
        }
    });
    let (watcher, mut failed, mut dropped, mut dead_ends) = results.into_inner().unwrap();
    report.runs_over_other_platforms -= dropped.len();
    dropped.sort();
    dropped.dedup();
    report.dropped_platforms = dropped;
    dead_ends.sort();
    dead_ends.dedup();
    report.dead_ends = dead_ends;
    failed.sort();
    failed.dedup();
    report.watcher = watcher;
    report.not_run = failed;
    report
}
