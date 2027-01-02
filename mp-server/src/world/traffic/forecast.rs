//! How late each train runs, for the departure boards: the delay it has now, carried on over
//! the stops ahead. The clients add it to the timetable on their boards only.
//!
//! What a late train makes up is what the timetable leaves over: between stops, over the time
//! the run really takes, and where a trip ends. The server's trains always drive as fast as
//! they may and wait at the platform, so their runs say how long each one takes, on any map.
//! Under way a train is also taken where it is: it can't arrive before the rest of the way is
//! driven, so one that is held or dawdles between stations shows before it is overdue.
//!
//! The boards also leave out the runs no train will make: those of a train that was removed as
//! stuck until it comes back, and a trip no train could be placed for.

use std::collections::HashMap;

use mp_proto::{msg, Data};

use super::train::{State, StopKey, Train};
use super::{Traffic, TURN_ACTIVATE, TURN_DEACTIVATE, WALK_SPEED};

const STEP: u16 = 30; // s: delays are told in whole steps of this, but for one that grows
const PACE: f64 = 15.0 * 60.0; // m/min: what is left of a run takes this long at least
const GROWN: f64 = 10.0 / 60.0; // min: from this late a delay that grows is told as such
const AHEAD: f64 = 90.0; // min: trips that start later than this are left out
const EVERY: f64 = 5.0 / 60.0; // min between two looks
const MOST: usize = 32; // entries of one message
const CANCELLED_AT_ONCE: usize = 64; // runs of one message
const RUN_SHARE: f64 = 0.75; // of the timetable's time: a run no train has made yet
const RUN_LEAST: f64 = 0.3; // of the timetable's time: less than this was not the run

/// Station and platform of a stop, as the timetables name them.
type Place = (String, Option<String>);
/// From one stop to the next: the fastest a train has made it, in minutes.
pub(super) type Runs = HashMap<(Place, Place), f64>;

fn place(train: &Train, key: StopKey) -> Place {
    let stop = train.stop_at(key);
    (stop.station.clone(), stop.platform.clone())
}

/// From this stop of a trip on, up to the trip's next entry, the train departs this late.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Late {
    /// index into the train's chain
    pub trip: usize,
    /// 1-based index in the trip's stop list, as the game counts
    pub stop: usize,
    pub seconds: u16,
    /// the train is held: it grows with the clock
    pub grows: bool,
}

/// A run no train will make.
#[derive(Debug, Clone, PartialEq)]
pub struct Cancelled {
    trip: String,
    /// day index its times count from
    day: i64,
    /// 1-based index in the trip's stop list, as the game counts: from this stop on
    stop: usize,
    /// the minute of its last departure, after which nobody needs to hear of it
    over: f64,
}

fn steps(late: f64) -> u16 {
    ((late.max(0.0) * 60.0 / STEP as f64) as u16).saturating_mul(STEP)
}

impl Traffic {
    /// A train of the server has run from one of its stops to the next in this many minutes.
    pub(super) fn learn_run(&mut self, train: &Train, from: StopKey, to: StopKey, minutes: f64) {
        let booked = train.stop_departure(to) - train.stop_departure(from);
        if minutes > booked * RUN_LEAST && minutes > 0.0 {
            let best = self.runs.entry((place(train, from), place(train, to))).or_insert(minutes);
            *best = best.min(minutes);
        }
    }

    /// Minutes the run between two stops takes.
    fn run_time(&self, train: &Train, from: StopKey, to: StopKey) -> f64 {
        let booked = (train.stop_departure(to) - train.stop_departure(from)).max(0.0);
        self.runs.get(&(place(train, from), place(train, to))).copied().unwrap_or(booked * RUN_SHARE)
    }

    /// Minutes a train stands at least at a stop before it can leave.
    fn standing(train: &Train, key: StopKey) -> f64 {
        let stop = train.stop_at(key);
        let dwell = Self::min_dwell(stop);
        if dwell > 0.0 { dwell + train.door_time / 60.0 } else { 0.0 }
    }

    /// The delays from the train's stop on; empty when it is on time.
    pub fn delays(&self, train: &Train) -> Vec<Late> {
        let mut out = Vec::new();
        let (false, Some(trip)) = (train.parked || train.is_unit(), train.trip()) else { return out };
        if trip.real.get(train.stop_index).is_none() {
            return out;
        }
        let now = self.clock.minutes;
        let here = train.stop_key();
        let due = train.stop_departure(here);
        // grows: its departure here moves on with the clock
        let (late, grows) = match train.state {
            State::Dwell => (now.max(train.ready_at) - due, now >= train.ready_at),
            _ => {
                // under way: it arrives a run after it left, but not before the rest of the way
                // is driven, and can't leave before it has stood there
                let usual = match train.left {
                    Some((from, at)) => at + self.run_time(train, from, here),
                    None => train.stop_arrival(here) + train.delay.max(0.0),
                };
                let soonest = now + train.target.unwrap_or(0.0).max(0.0) / PACE;
                (due.max(usual.max(soonest) + Self::standing(train, here)) - due, soonest > usual)
            }
        };
        let mut late = late.max(0.0);
        let grows = grows && late > GROWN;

        let mut prev = here;
        for t in here.trip..train.chain.len() {
            let trip = &train.chain[t];
            if t > here.trip && !trip.real.is_empty() && train.stop_departure(StopKey { trip: t, real: 0 }) - now > AHEAD {
                break;
            }
            // the first entry of a trip counts from its start
            let mut told = 0;
            let mut tell = |stop: usize, late: f64, told: &mut u16| {
                // one that grows is told from the start, and to the second: the clients let
                // it run on, else the minutes on their boards would go down and up
                let grows = grows && late > 0.0;
                let step = steps(late) + if grows { STEP } else { 0 };
                if step != *told && out.len() < MOST {
                    let stop = if *told == 0 { 1 } else { stop };
                    let seconds = if grows { (late * 60.0) as u16 } else { step };
                    out.push(Late { trip: t, stop, seconds, grows });
                    *told = step;
                }
            };
            let first = if t == here.trip {
                tell(1, late, &mut told);
                here.real + 1
            } else {
                0
            };
            for i in first..trip.real.len() {
                if i > 0 && trip.passes(i) {
                    continue;
                }
                let key = StopKey { trip: t, real: i };
                late = self.carried(train, prev, key, late);
                prev = key;
                tell(trip.real[i] + 1, late, &mut told);
            }
            if steps(late) == 0 {
                break; // made up: it can't get later than this again
            }
        }
        out
    }

    /// The delay at stop `key` of a train that departed `late` minutes late at `prev`, the stop
    /// before it. Never more than before: what else holds it up shows when it happens.
    fn carried(&self, train: &Train, prev: StopKey, key: StopKey, late: f64) -> f64 {
        let stop = train.stop_at(key);
        // the next trip starts where the last one ended: it has arrived with that one
        let next_trip = key.trip != prev.trip;
        let there = next_trip && place(train, prev) == place(train, key);
        let arrives = if there {
            train.stop_arrival(prev) + late
        } else {
            train.stop_departure(prev) + late + self.run_time(train, prev, key)
        };
        let turns = stop.turn_around || there && !train.chain[prev.trip].is_service_run && !train.chain[key.trip].is_service_run;
        let needs = if turns {
            let walk = (train.length / WALK_SPEED).min(if stop.fast_turn_around { 3.0 } else { f64::INFINITY });
            (TURN_DEACTIVATE + walk + TURN_ACTIVATE) / 60.0
        } else {
            Self::standing(train, key)
        };
        (arrives + needs - train.stop_departure(key)).clamp(0.0, late)
    }

    /// TRAIN_DELAY: the delays the clients have been told of.
    pub fn delay_message(&self, train: &Train) -> Data {
        let delays: Vec<Data> = train
            .told_late
            .iter()
            .map(|l| {
                Data::new()
                    .with("tripKey", train.chain[l.trip].game_key())
                    .with("tripDay", self.clock.date_of_day(train.day_of(l.trip)))
                    .with("stopIndex", l.stop.min(255))
                    .with("late", l.seconds)
                    .with("growing", l.grows as u8)
            })
            .collect();
        Data::new().with("trainId", train.id).with("delays", delays)
    }

    /// From stop `from` of a train on, up to (not including) its trip `until`, no train runs.
    pub(super) fn cancel_runs(&mut self, train: &Train, from: StopKey, until: usize) {
        let now = self.clock.minutes;
        self.cancelled.retain(|c| c.over > now);
        let known = self.cancelled.len();
        for t in from.trip..until.min(train.chain.len()) {
            let trip = &train.chain[t];
            let real = if t == from.trip { from.real } else { 0 };
            if real >= trip.real.len() {
                continue;
            }
            let over = train.stop_departure(StopKey { trip: t, real: trip.real.len() - 1 });
            if over > now {
                let stop = if real == 0 { 1 } else { trip.real[real] + 1 };
                self.cancelled.push(Cancelled { trip: trip.game_key(), day: train.day_of(t), stop, over });
            }
        }
        for d in self.cancelled_messages(known) {
            self.emit(msg::RUNS_CANCELLED, d);
        }
    }

    /// RUNS_CANCELLED: the cancelled runs from this one on (0: all, for a client that joins).
    pub fn cancelled_messages(&self, from: usize) -> Vec<Data> {
        self.cancelled[from..]
            .chunks(CANCELLED_AT_ONCE)
            .map(|chunk| {
                let runs: Vec<Data> = chunk
                    .iter()
                    .map(|c| Data::new().with("tripKey", c.trip.clone()).with("tripDay", self.clock.date_of_day(c.day)).with("stopIndex", c.stop.min(255)))
                    .collect();
                Data::new().with("runs", runs)
            })
            .collect()
    }

    /// Tells the clients the delays that changed.
    pub(super) fn tell_delays(&mut self) {
        let now = self.clock.minutes;
        if (now - self.delays_at).abs() < EVERY {
            return;
        }
        self.delays_at = now;
        let changed: Vec<(u16, Vec<Late>)> = self
            .trains
            .values()
            .filter_map(|train| {
                let delays = self.delays(train);
                (delays != train.told_late).then_some((train.id, delays))
            })
            .collect();
        for (id, delays) in changed {
            if let Some(train) = self.trains.get_mut(&id) {
                train.told_late = delays;
            }
            let d = self.delay_message(&self.trains[&id]);
            self.emit(msg::TRAIN_DELAY, d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::testing::berlin;
    use super::super::RemoveReason;
    use std::collections::HashMap;

    fn run(tr: &mut Traffic, minutes: f64, told: &mut HashMap<i64, Data>) {
        for _ in 0..(minutes * 120.0) as usize {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for (t, d) in tr.events.drain(..) {
                if t == msg::TRAIN_DELAY {
                    told.insert(d.int("trainId"), d);
                }
            }
        }
    }

    /// A train held at its stop is late there and at the stops ahead, never later further on,
    /// and the clients hear of it.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_held_train_is_told_late() {
        let Some(mut tr) = berlin(12.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut told = HashMap::new();
        run(&mut tr, 10.0, &mut told);
        let id = tr
            .trains
            .values()
            .find(|t| t.state == State::Dwell && !t.parked && !t.is_hidden() && t.stop_index > 0 && t.stop_index + 4 < t.trip().unwrap().real.len())
            .expect("a train at a stop on its way")
            .id;
        let train = tr.trains.get_mut(&id).unwrap();
        let due = train.stop_departure(train.stop_key());
        train.ready_at = due + 6.0;
        train.depart_at = due;

        let delays = tr.delays(&tr.trains[&id]);
        let here = tr.trains[&id].trip_index;
        assert_eq!((delays[0].trip, delays[0].stop, delays[0].seconds), (here, 1, 360), "{delays:?}");
        for pair in delays.windows(2) {
            assert!(pair[1].seconds <= pair[0].seconds || pair[1].trip != pair[0].trip, "{delays:?}");
        }
        assert!(delays.iter().all(|l| l.seconds <= 360), "{delays:?}");

        // past the time it is ready, the delay runs on with the clock, to the second
        let train = tr.trains.get_mut(&id).unwrap();
        let (ready, now) = (train.ready_at, tr.clock.minutes);
        train.ready_at = due;
        while tr.clock.minutes < due + 2.0 {
            tr.clock.advance(0.5);
        }
        let before = tr.delays(&tr.trains[&id])[0];
        for _ in 0..40 {
            tr.clock.advance(0.5);
        }
        let after = tr.delays(&tr.trains[&id])[0];
        assert!(before.grows && (19..=21).contains(&(after.seconds - before.seconds)), "{before:?} {after:?}");
        tr.clock.minutes = now;
        tr.trains.get_mut(&id).unwrap().ready_at = ready;

        run(&mut tr, 0.2, &mut told);
        let message = &told[&(id as i64)];
        assert!(message.list("delays")[0].int("late") >= 300);
        assert_eq!(message.list("delays")[0].str("tripKey"), tr.trains[&id].trip().unwrap().game_key());

        // once it has left, it is late on the way too
        run(&mut tr, 7.0, &mut told);
        let train = &tr.trains[&id];
        assert!(train.delay > 4.0, "it left {:.1} min late", train.delay);
        assert!(tr.delays(train).first().is_some_and(|l| l.seconds >= 180), "{:?}", tr.delays(train));
    }

    /// A player's train counts from where it is: driven at the usual pace its forecast stays,
    /// standing between two stops it is late before it is overdue at the next one.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_players_train_counts_from_where_it_is() {
        let Some(mut tr) = berlin(12.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        tr.idle_takeover = 0.0;
        run(&mut tr, 10.0, &mut HashMap::new());
        // at a stop, with a long run ahead
        let id = tr
            .trains
            .values()
            .find(|t| {
                let here = t.stop_key();
                let next = StopKey { real: here.real + 1, ..here };
                t.state == State::Dwell && !t.parked && !t.is_hidden() && !t.turn_pending && t.has_way_on() && here.real > 0
                    && here.real + 2 < t.trip().unwrap().real.len()
                    && t.stop_departure(next) - t.stop_departure(here) >= 1.5
            })
            .expect("a train before a long run")
            .id;
        assert!(tr.take_over(id, 1).0);
        let now = tr.clock.minutes;
        let train = tr.trains.get_mut(&id).unwrap();
        (train.depart_at, train.ready_at) = (now, now);
        run(&mut tr, 1.0 / 120.0, &mut HashMap::new());
        let train = &tr.trains[&id];
        assert_eq!(train.state, State::Running);
        let (here, from, odo, leg) = (train.stop_key(), train.left.unwrap().0, train.odo, train.target.unwrap());
        let takes = tr.run_time(train, from, here);
        let at_departure = tr.delays(train);
        // the report of a player d m further along the way
        let report = |tr: &mut Traffic, d: f64, speed: f64| {
            let t = &tr.trains[&id];
            let (mut left, mut at) = (t.front.1 + d, t.front);
            for &seg in &t.route {
                at = (seg, left.min(tr.router.length(seg)));
                left -= tr.router.length(seg);
                if left <= 0.0 {
                    break;
                }
            }
            tr.player_report(id, 1, at.0, at.1, speed, false);
        };

        let pace = leg / (takes * 60.0); // m/s
        for _ in 0..1200 {
            if tr.trains[&id].odo - odo >= leg / 2.0 {
                break;
            }
            report(&mut tr, pace * 0.5, pace);
            run(&mut tr, 1.0 / 120.0, &mut HashMap::new());
            assert_eq!(tr.delays(&tr.trains[&id]), at_departure);
        }
        let train = &tr.trains[&id];
        assert!(train.odo - odo >= leg / 2.0, "driven {:.0} of {leg:.0} m", train.odo - odo);

        // it stands there until it would have to leave the next stop
        let until = train.stop_departure(here) - Traffic::standing(train, here);
        report(&mut tr, 0.0, 0.0);
        while tr.clock.minutes < until {
            run(&mut tr, 1.0 / 120.0, &mut HashMap::new());
        }
        let train = &tr.trains[&id];
        assert_eq!(train.state, State::Running);
        let before = tr.delays(train)[0];
        let rest = train.target.unwrap() / PACE * 60.0; // s
        assert!(before.grows && (before.seconds as f64 - rest).abs() < 2.0, "{before:?}, {rest:.0} s left to drive");
        // and stays expected the same time after that
        run(&mut tr, 1.0 / 3.0, &mut HashMap::new());
        let after = tr.delays(&tr.trains[&id])[0];
        assert!((19..=21).contains(&(after.seconds - before.seconds)), "{before:?} {after:?}");
    }

    /// Any train held between two stops is late before it is overdue at the next one.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_train_held_between_stations_is_told_late() {
        let Some(mut tr) = berlin(12.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        run(&mut tr, 10.0, &mut HashMap::new());
        let train = tr
            .trains
            .values()
            .find(|t| {
                let here = t.stop_key();
                t.state == State::Running && !t.parked && t.target.is_some_and(|m| m > 600.0) && tr.delays(t).is_empty()
                    && t.left.is_some_and(|(from, _)| t.stop_departure(here) - t.stop_departure(from) >= 1.5)
            })
            .expect("a train on a long run");
        let (id, here) = (train.id, train.stop_key());
        let until = train.stop_departure(here) - Traffic::standing(train, here);
        // only the clock runs: it stays where it is
        while tr.clock.minutes < until {
            tr.clock.advance(0.5);
        }
        let delays = tr.delays(&tr.trains[&id]);
        assert!(delays.first().is_some_and(|l| l.grows && l.seconds >= 30), "{delays:?}");
    }

    /// A train removed as stuck: the boards hear which runs are not made until it comes back.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn runs_of_a_stuck_train_are_cancelled() {
        let Some(mut tr) = berlin(12.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        run(&mut tr, 10.0, &mut HashMap::new());
        let id = tr
            .trains
            .values()
            .find(|t| t.state == State::Running && t.stop_index > 0 && t.trip_index + 3 < t.chain.len())
            .expect("a train with trips ahead")
            .id;
        let mut train = tr.trains.remove(&id).unwrap();
        tr.events.clear();
        tr.remove(&mut train, RemoveReason::Stuck);
        let told: Vec<Data> = tr.events.iter().filter(|e| e.0 == msg::RUNS_CANCELLED).flat_map(|e| e.1.list("runs").to_vec()).collect();
        let back = (train.trip_index + 1..train.chain.len())
            .find(|&i| tr.pending.iter().any(|p| p.chain[0].id == train.chain[i].id && p.day_of(0) == train.day_of(i)))
            .expect("it comes back");
        let cancelled: Vec<String> = told.iter().map(|d| d.str("tripKey").to_string()).collect();
        let left_out: Vec<String> = (train.trip_index..back).map(|i| train.chain[i].game_key()).collect();
        assert_eq!(cancelled, left_out);
        assert_eq!(told[0].int("stopIndex"), train.trip().unwrap().real[train.stop_index] as i64 + 1);
        assert!(told[1..].iter().all(|d| d.int("stopIndex") == 1));
        // a client that joins hears the same
        let joining: Vec<Data> = tr.cancelled_messages(0).iter().flat_map(|m| m.list("runs").to_vec()).collect();
        assert!(told.iter().all(|d| joining.contains(d)));
    }

    /// Trains on time are not mentioned.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn most_trains_are_on_time() {
        let Some(mut tr) = berlin(12.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        run(&mut tr, 30.0, &mut HashMap::new());
        let late = tr.trains.values().filter(|t| tr.delays(t).iter().any(|l| l.seconds >= 120)).count();
        assert!(late * 4 < tr.trains.len(), "{late} of {} trains are late", tr.trains.len());
    }
}
