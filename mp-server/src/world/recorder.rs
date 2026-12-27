//! Records the server's own traffic as the export mod records a singleplayer game
//! (MPX_Recorder.lua), for `compare`. Both look at the same things at the same moments: what
//! differs then is the traffic, not the recording.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::clock::WorldClock;
use super::traffic::{State, Traffic, Train, KMH};
use crate::dates;
use crate::gamedata::GameData;
use crate::mapdata::MapData;
use crate::recording::{Event, Header, Record, Recording, NONE};

/// s between two places of a driving train (SAMPLE_SECONDS)
const SAMPLE: f64 = 5.0;
/// m/s (MOVING)
const MOVING: f64 = 0.1;

#[derive(Default)]
struct Seen {
    /// position in the chain and stop it was last seen at
    at: Option<(usize, usize)>,
    stands: Option<(String, usize)>,
    odo: f64,
    limits: Option<[f64; 5]>,
    segment: i64,
    sampled: f64,
    /// routes whose signals show them: signal, odo, aspect, km/h
    shown: Vec<(String, f64, String, f64)>,
}

#[derive(Default)]
pub struct Recorder {
    trains: HashMap<u16, Seen>,
    /// the same train id may be given to another train later
    numbers: HashMap<u16, (u32, String)>,
    last_number: u32,
    pub records: Vec<Record>,
    /// stops at a parking track the dispatching gives out: every game its own (trip, stop)
    pub depot_stops: HashSet<(String, usize)>,
}

/// The game's id of a train's current trip, with its date (Timetable.getLatestUniqueId).
fn trip_id(traffic: &Traffic, train: &Train) -> Option<String> {
    let (y, m, d) = dates::civil_from_days(traffic.clock.date_of_day(train.day_index));
    Some(format!("{:02}-{m:02}-{d:02}_{}", y % 100, train.trip()?.game_key()))
}

fn kmh(limit: Option<f64>) -> f64 {
    limit.filter(|v| v.is_finite()).map_or(NONE, |v| v / KMH)
}

impl Recorder {
    /// After each update. `offset`: minutes between the clock's midnight and the recording's.
    pub fn observe(&mut self, traffic: &Traffic, offset: f64) {
        let t = traffic.clock.minutes + offset;
        let gone: Vec<u16> = self.trains.keys().filter(|id| !traffic.trains.contains_key(id)).copied().collect();
        for id in gone {
            self.trains.remove(&id);
            let (train, trip) = self.numbers.remove(&id).unwrap_or_default();
            self.records.push(Record { t, train, trip, event: Event::Off });
        }
        for train in traffic.trains.values().filter(|x| matches!(x.state, State::Dwell | State::Running)) {
            self.observe_train(traffic, train, t);
        }
    }

    fn observe_train(&mut self, traffic: &Traffic, train: &Train, t: f64) {
        let (Some(trip), Some(stop)) = (trip_id(traffic, train), train.stop()) else { return };
        let is_new = !self.trains.contains_key(&train.id);
        if is_new {
            self.last_number += 1;
        }
        let last_number = self.last_number;
        let known = self.numbers.entry(train.id).or_insert((last_number, String::new()));
        known.1.clone_from(&trip);
        let number = known.0;
        let seen = self.trains.entry(train.id).or_default();
        let mut write = |trip: &str, event: Event| self.records.push(Record { t, train: number, trip: trip.to_string(), event });

        let key = train.stop_key();
        let timetable = train.trip().unwrap();
        let index = timetable.real[train.stop_index] + 1;
        let platform = train.leg.as_ref().filter(|l| l.stop == key).map(|l| l.platform.as_str()).or(stop.platform.as_deref()).unwrap_or("?");
        let place = format!("{}/{platform}", stop.station);
        if is_new {
            write(&trip, Event::On { stop: index, platform: place.clone(), length: train.length, at: train.front });
            seen.odo = train.odo;
        }

        // the signals its front ran over; what they showed is known from before
        let metres = train.odo - std::mem::replace(&mut seen.odo, train.odo);
        if metres > 0.0 {
            for (segment, lo, hi) in traffic.router.tail_of(train.front, &train.trail, metres).into_iter().rev() {
                for &s in traffic.map.signals_by_segment.get(&segment).map_or(&[][..], |v| v) {
                    let signal = &traffic.map.signals[s];
                    if !signal.main || signal.distance <= lo || signal.distance > hi {
                        continue;
                    }
                    let shown = seen.shown.iter().rev().find(|x| x.0 == signal.id);
                    let (aspect, speed) = shown.map_or((String::new(), NONE), |x| (x.2.clone(), x.3));
                    write(&trip, Event::Pass { signal: signal.id.clone(), aspect, speed });
                }
            }
        }

        if train.state == State::Dwell && seen.at != Some((train.trip_index, train.stop_index)) {
            seen.at = Some((train.trip_index, train.stop_index));
            seen.stands = Some((trip.clone(), index));
            if timetable.depot_stops().contains(&train.stop_index) {
                self.depot_stops.insert((trip.clone(), index));
            }
            write(&trip, Event::Arrive { stop: index, platform: place, at: train.front });
        }
        if train.speed > MOVING {
            if let Some((trip, stop)) = seen.stands.take() {
                write(&trip, Event::Depart { stop });
            }
        }

        let limits = [kmh(train.signal_limit), kmh(train.sign_limit), kmh(train.temp_limit), kmh(Some(traffic.track_limit(train))), kmh(Some(train.vmax))];
        if seen.limits != Some(limits) {
            seen.limits = Some(limits);
            write(&trip, Event::Limits { at: train.front, limits, bodiless: false });
        }
        if train.speed > MOVING && (train.front.0 != seen.segment || (t - seen.sampled) * 60.0 >= SAMPLE) {
            (seen.segment, seen.sampled) = (train.front.0, t);
            write(&trip, Event::At { at: train.front, speed: train.speed / KMH, bodiless: false });
        }

        // the routes its signals show by now
        for e in train.signal_routes.iter().filter(|e| e.clear_at <= traffic.clock.minutes) {
            let (aspect, speed) = (e.shown.clone().unwrap_or_default(), e.speed.unwrap_or(NONE));
            match seen.shown.iter_mut().find(|x| x.0 == e.signal && (x.1 - e.odo).abs() < 1.0) {
                Some(x) => (x.2, x.3) = (aspect, speed),
                None => {
                    write(&trip, Event::Route { signal: e.signal.clone(), target: e.target.clone(), aspect: aspect.clone(), speed });
                    seen.shown.push((e.signal.clone(), e.odo, aspect, speed));
                }
            }
        }
        let still_set = |x: &(String, f64, String, f64)| train.signal_routes.iter().any(|e| e.signal == x.0 && (x.1 - e.odo).abs() < 1.0);
        seen.shown.retain(|x| x.1 > train.odo - 50.0 || still_set(x));
    }
}

/// The server's traffic for the time of a recording, from the start of the game on.
pub fn simulate(map: Arc<MapData>, data: Arc<GameData>, header: &Header, to: f64, seed: u64, step: f64, off_map: Vec<String>) -> (Recording, HashSet<(String, usize)>) {
    // the game may have started the day before
    let days = (header.session_start / 1440.0).floor();
    let offset = days * 1440.0;
    let clock = WorldClock::new(header.day + days as i64, header.session_start - offset, 1.0);
    let mut traffic = Traffic::new(map, data, clock, header.density, seed, off_map);
    let mut recorder = Recorder::default();
    while traffic.clock.minutes + offset < to {
        traffic.clock.advance(step);
        traffic.update(step);
        traffic.events.clear();
        traffic.notices.clear();
        traffic.log.clear();
        if traffic.clock.minutes + offset >= header.from {
            recorder.observe(&traffic, offset);
        }
    }
    (Recording { header: header.clone(), records: recorder.records, to }, recorder.depot_stops)
}
