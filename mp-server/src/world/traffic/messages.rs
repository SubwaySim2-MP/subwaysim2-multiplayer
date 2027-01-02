//! What the clients are told about trains.

use mp_proto::{msg, Data};

use super::formation::cars_text;
use super::train::{Doors, RouteEntry, StopKey, Train};
use super::Traffic;
use crate::mapdata::round_half_even;

impl Traffic {
    pub(super) fn emit(&mut self, t: u8, data: Data) {
        self.events.push((t, data));
    }

    // -- messages ------------------------------------------------------------------------

    /// The train's current trip as the game knows it: key of the game's timetable id, day
    /// of the day plan (the id's date prefix), 1-based index of the current stop.
    pub fn trip_fields(&self, train: &Train, mut d: Data) -> Data {
        match train.trip().filter(|_| !train.is_unit()) {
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
        let (composition, base, cars) = self.listed(train);
        let d = Data::new()
            .with("trainId", train.id)
            .with("line", &trip.line)
            .with("service", train.describe())
            .with("composition", composition)
            .with("length", train.length)
            .with("hidden", if trip.hidden { 1 } else { 0 })
            .with("load", round_half_even(train.load) as i64)
            .with("baseComposition", base)
            .with("cars", cars_text(&cars))
            .with("course", train.course as i64)
            .with("unit", train.is_unit() as i64);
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

    pub(super) fn notify_stop(&mut self, train: &Train) {
        let d = self.stop_message(train);
        self.emit(msg::TRAIN_STOP, d);
    }

    pub(super) fn notify_depart(&mut self, train: &Train) {
        self.emit(msg::TRAIN_DEPART, Data::new().with("trainId", train.id).with("load", round_half_even(train.load) as i64));
    }

    pub(super) fn notify_route_set(&mut self, train: &Train, e: &RouteEntry) {
        self.emit(msg::ROUTE_SET, Self::route_message(train, e));
    }

    /// Tell the clients when the train runs to another platform than its timetable has, or than
    /// they know (another one, or the timetable's again).
    pub(super) fn notify_platforms(&mut self, train: &mut Train) {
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
    pub(super) fn notify_depot_tracks(&mut self, train: &mut Train, from: usize) {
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

    pub(super) fn platform_message(&self, train: &Train, key: StopKey, platform: &str) -> Data {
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

    pub(super) fn notify_route_cancel(&mut self, train: &Train, e: &RouteEntry) {
        self.emit(msg::ROUTE_CANCEL, Data::new().with("trainId", train.id).with("signal", &e.signal));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use super::super::testing::berlin;
    use super::super::train::State;

    /// Clients are told that a train stands at its stop also when it opens no doors there: a
    /// parked train is dark and has no driver only then (MP_Puppets.updateParked).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
}
