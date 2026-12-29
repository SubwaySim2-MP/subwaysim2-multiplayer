//! How late each train runs, for the departure boards: the delay it has now, carried on over
//! the stops ahead. The clients add it to the timetable on their boards only.
//!
//! What a late train makes up is what the timetable leaves over: between stops, over the time
//! the run really takes, and where a trip ends. The server's trains always drive as fast as
//! they may and wait at the platform, so their runs say how long each one takes, on any map.

use std::collections::HashMap;

use mp_proto::{msg, Data};

use super::train::{State, StopKey, Train};
use super::{Traffic, TURN_ACTIVATE, TURN_DEACTIVATE, WALK_SPEED};

const STEP: u16 = 30; // s: delays are told in whole steps of this
const AHEAD: f64 = 90.0; // min: trips that start later than this are left out
const EVERY: f64 = 5.0 / 60.0; // min between two looks
const MOST: usize = 32; // entries of one message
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
        let (false, Some(trip)) = (train.parked, train.trip()) else { return out };
        if trip.real.get(train.stop_index).is_none() {
            return out;
        }
        let now = self.clock.minutes;
        let here = train.stop_key();
        let due = train.stop_departure(here);
        let mut late = match train.state {
            State::Dwell => now.max(train.ready_at) - due,
            _ => {
                // under way: it arrives a run after it left, and can't leave before now
                let arrives = match train.left {
                    Some((from, at)) => at + self.run_time(train, from, here),
                    None => train.stop_arrival(here) + train.delay.max(0.0),
                };
                due.max(arrives.max(now) + Self::standing(train, here)) - due
            }
        }
        .max(0.0);

        let mut prev = here;
        for t in here.trip..train.chain.len() {
            let trip = &train.chain[t];
            if t > here.trip && !trip.real.is_empty() && train.stop_departure(StopKey { trip: t, real: 0 }) - now > AHEAD {
                break;
            }
            // the first entry of a trip counts from its start
            let mut told = 0;
            let mut tell = |stop: usize, seconds: u16, told: &mut u16| {
                if seconds != *told && out.len() < MOST {
                    let stop = if *told == 0 { 1 } else { stop };
                    out.push(Late { trip: t, stop, seconds });
                    *told = seconds;
                }
            };
            let first = if t == here.trip {
                tell(1, steps(late), &mut told);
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
                tell(trip.real[i] + 1, steps(late), &mut told);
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
            })
            .collect();
        Data::new().with("trainId", train.id).with("delays", delays)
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
