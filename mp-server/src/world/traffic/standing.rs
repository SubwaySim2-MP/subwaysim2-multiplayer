//! Units that stand in a siding, as trains of their own: dark, without a driver, not for players.
//! Which ones, where and when says the game data's list (gamedata/standing.rs); formation.rs couples
//! them and leaves them.
//!
//! A unit holds no routes, it only stands on the track: the siding is closed to other trains, but
//! for the one that couples it, which comes in on sight (`coupling_point`). One that waits for a
//! train stays COUPLE_WAIT longer than planned, and as long as such a train is on its way
//! (USB_U8Units.isSidingAwaited).

use std::sync::Arc;

use mp_proto::{msg, Data};
use rand::Rng;

use super::authority::conflicts;
use super::cars::CarDraw;
use super::formation::Change;
use super::players::BODY_GAP;
use super::train::{Leg, State, StopKey, Train};
use super::{RemoveReason, Traffic};
use crate::gamedata::{StandingUnit, Stop};
use crate::world::routing::{Piece, Pos};

const COUPLE_WAIT: f64 = 30.0; // min a unit waits at least after its planned coupling (USB_U8Units.COUPLE_WAIT)
const PLACED_UNTIL: f64 = 1.0; // min before its end a unit no longer appears (USB_U8Units.update)
const STAY: f64 = 3.0; // min a unit that was left stays if the list doesn't have it (USB_Map: stayMinutes)
const COUPLING_GAP: f64 = BODY_GAP; // m before the unit a train stops to couple: a player's gets no closer (in the game 0.3)

/// What makes a train a unit that stands there.
#[derive(Debug, Clone)]
pub(super) struct Standing {
    /// world minutes: gone from then on, if no train is on its way to couple it
    until: f64,
}

/// A unit still to come: of the list, and the day index its times count from.
pub(super) type UnitDue = (StandingUnit, i64);

/// Its composition, cars, where its front is (looking the way trains come in) and if its rear
/// leads seen that way.
pub(super) struct NewUnit {
    pub(super) composition: String,
    pub(super) cars: Vec<CarDraw>,
    pub(super) front: Pos,
    pub(super) rear_leads: bool,
}

impl Traffic {
    /// The unit that stands at a platform of a stop.
    fn unit_at(&self, stop: &Stop, platform: &str) -> Option<u16> {
        let here = |u: &&Train| u.standing.is_some() && u.stop().is_some_and(|s| s.station == stop.station && s.platform.as_deref() == Some(platform));
        self.trains.values().find(here).map(|u| u.id)
    }

    /// The unit that stands where a train has to couple one.
    pub(super) fn unit_for(&self, train: &Train, key: StopKey) -> Option<u16> {
        let stop = train.stop_at(key);
        let platform = train.leg.as_ref().filter(|l| l.stop == key).map(|l| l.platform.as_str()).or(stop.platform.as_deref())?;
        self.unit_at(stop, platform)
    }

    /// Is a train on its way to couple a unit in the siding where this one stands, however late it is?
    fn is_awaited(&self, unit: &Train) -> bool {
        let Some((stop, platform)) = unit.stop().and_then(|s| Some((s, s.platform.as_deref()?))) else { return false };
        let couples_it = |t: &Train, key: StopKey| {
            let there = t.stop_at(key);
            there.station == stop.station && there.platform.as_deref() == Some(platform)
        };
        self.trains.values().filter(|t| t.standing.is_none()).any(|t| Self::changes(t).any(|(key, change)| change == Change::Couple && couples_it(t, key)))
    }

    /// Where a train stops to couple at a stop: units stand at the far end of the siding, where the
    /// longer train will stand. `pos`: its own stop point.
    pub(super) fn coupling_point(&self, train: &Train, key: StopKey, platform: &str, direction: usize, pos: Pos) -> Pos {
        if Self::change_at(train, key) != Some(Change::Couple) {
            return pos;
        }
        let units = self.data.compositions.get(&train.base_composition).map_or(0, |c| c.vehicles.len());
        let Some(end) = self.router.stop_position(&train.stop_at(key).station, platform, direction, None).filter(|_| units > 0) else { return pos };
        let length = train.length / units as f64 + COUPLING_GAP;
        let trail = self.router.trail_behind(end, length);
        self.router.tail_of(end, &trail, length).last().map_or(pos, |&(seg, lo, _)| (seg, lo))
    }

    /// The train's way ends at route distance s, where it couples a unit: its id and the route
    /// distance at which the train has to stop before it.
    pub(super) fn unit_ahead(&self, train: &Train, s: f64) -> Option<(u16, f64)> {
        let key = train.stop_points().iter().find(|p| (p.s - s).abs() < 0.5)?.key;
        if Self::change_at(train, key) != Some(Change::Couple) {
            return None;
        }
        let unit = &self.trains[&self.unit_for(train, key)?];
        let &(near, lo, _) = self.router.tail_of(unit.front, &unit.trail, unit.length).last()?;
        let (_, start, _) = self.router.along(train.front.1, &train.route).find(|p| p.0 == near)?;
        Some((unit.id, start + lo - COUPLING_GAP)).filter(|x| x.1 > 0.0)
    }

    /// The stop point at route distance s, the last one planned, is `by` metres further on.
    pub(super) fn move_last_stop(train: &mut Train, by: f64) {
        if let Some(leg) = train.ahead.back_mut() {
            leg.length += by;
            return;
        }
        train.target = train.target.map(|t| t + by);
        if let Some(leg) = train.next_leg.as_mut().or(train.leg.as_mut()) {
            leg.length += by;
        }
    }

    // -- appearing and disappearing ----------------------------------------------------------

    /// The units whose time has come appear. One that a train leaves there only if that was before
    /// the world started and another train couples it.
    pub(super) fn place_units(&mut self, now: f64) {
        let started = *self.started_at.get_or_insert(now);
        let mut due = std::mem::take(&mut self.units_due);
        due.retain(|(unit, day)| {
            let midnight = *day as f64 * 1440.0;
            let (from, to) = (midnight + unit.from, midnight + unit.to);
            if now >= to - PLACED_UNTIL || unit.left_by_train && !(unit.waits_for_train && from < started) {
                return false;
            }
            now < from || !self.place_unit(unit, *day)
        });
        self.units_due = due;
    }

    /// False: no room, or no free number; it is tried again.
    fn place_unit(&mut self, unit: &StandingUnit, day: i64) -> bool {
        let Some(direction) = self.siding_direction(&unit.station, &unit.platform) else { return false };
        let free: Vec<(String, f64)> = unit.compositions.iter().filter(|c| self.has_numbers_for(&c.0, &c.0)).cloned().collect();
        let total: f64 = free.iter().map(|c| c.1).sum();
        if total <= 0.0 {
            return false;
        }
        let mut r = self.car_rng.gen::<f64>() * total;
        let drawn = free.iter().find(|c| {
            r -= c.1;
            r <= 0.0
        });
        let composition = drawn.unwrap_or(&free[0]).0.clone();
        let Some(front) = self.router.stop_position(&unit.station, &unit.platform, direction, None) else { return false };
        let length = self.composition_data(&composition, &composition).0;
        let track: Vec<Piece> =
            self.router.tail_of(front, &self.router.trail_behind(front, length), length).into_iter().map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi)).collect();
        if conflicts(&track, &self.occupancy(None), None).is_some() || self.held_by_others(&track, 0, &[]) {
            return false;
        }
        let cars = self.draw_cars(&composition, &composition);
        let midnight = day as f64 * 1440.0;
        let until = midnight + unit.to + if unit.waits_for_train { COUPLE_WAIT } else { 0.0 };
        let new = NewUnit { composition, cars, front, rear_leads: direction == 2 };
        let id = self.add_unit(unit, day, new, until);
        self.log.push(format!("{}: unit {id} ({}) stands in {}/{}", self.clock, self.trains[&id].composition, unit.station, unit.platform));
        self.tell_unit(id);
        true
    }

    /// The platform direction in which trains come into a siding to couple or to leave a unit.
    fn siding_direction(&mut self, station: &str, platform: &str) -> Option<usize> {
        let siding = (station.to_string(), platform.to_string());
        if let Some(known) = self.siding_directions.get(&siding) {
            return *known;
        }
        let uses = |s: &Stop| s.station == station && s.platform.as_deref() == Some(platform) && (s.couple_standing || s.uncouple_front_units > 0);
        let mut trips: Vec<_> = self.data.timetables.values().filter_map(|t| Some((t, t.stops.iter().position(uses)?))).collect();
        trips.sort_by_key(|x| x.0.id);
        let found = trips.iter().find_map(|(trip, stop)| self.stop_directions(trip)?.get(*stop).copied());
        if found.is_none() {
            self.problems.push(format!("{}: no train comes into {station}/{platform}: no unit can stand there", self.clock));
        }
        self.siding_directions.insert(siding, found);
        found
    }

    fn add_unit(&mut self, unit: &StandingUnit, day: i64, new: NewUnit, until: f64) -> u16 {
        let rng = self.rng.clone();
        let mut train = self.new_train(vec![Arc::new(unit.timetable(unit.from, unit.to))], day, 0);
        self.rng = rng; // the traffic's chance is the same without units
        (train.length, train.vmax, train.door_time) = self.composition_data(&new.composition, &new.composition);
        (train.composition, train.base_composition, train.cars) = (new.composition.clone(), new.composition, new.cars);
        train.told_length = train.length;
        train.front = new.front;
        train.trail = self.router.trail_behind(new.front, train.length);
        train.route = vec![new.front.0];
        (train.rear_leads, train.cab_rear_leads, train.arrived_leads) = (new.rear_leads, new.rear_leads, new.rear_leads);
        let (key, now) = (train.stop_key(), self.clock.minutes);
        train.state = State::Dwell;
        train.target = Some(0.0);
        train.leg = Some(Leg {
            segments: Arc::new(vec![new.front.0]),
            length: 0.0,
            stop: key,
            reverse_first: false,
            platform: unit.platform.clone(),
            direction: if new.rear_leads { 2 } else { 1 },
            vias: vec![],
            stranded: false,
        });
        (train.ready_at, train.stopped_since) = (now, Some(now));
        train.depart_at = train.stop_departure(key);
        train.standing = Some(Standing { until });
        let id = train.id;
        self.trains.insert(id, train);
        id
    }

    /// The train leaves these at its stop: as long as the list says.
    pub(super) fn leave_unit(&mut self, train: &Train, key: StopKey, new: NewUnit) -> u16 {
        let now = self.clock.minutes;
        let stop = train.stop_at(key);
        let here = |u: &&StandingUnit| u.left_by_train && u.station == stop.station && Some(u.platform.as_str()) == stop.platform.as_deref();
        let today = self.clock.day_index();
        let listed = (today - 1..=today + 1).flat_map(|day| self.data.standing_units_on(self.clock.date_of_day(day)).filter(here).map(move |u| (u.clone(), day)));
        let begins = |x: &UnitDue| x.1 as f64 * 1440.0 + x.0.from;
        let nearest = listed.min_by(|a, b| (begins(a) - now).abs().total_cmp(&(begins(b) - now).abs()));
        let platform = train.leg.as_ref().map(|l| l.platform.clone()).or(stop.platform.clone()).unwrap_or_default();
        let (mut unit, day) = nearest.unwrap_or_else(|| {
            let from = now - today as f64 * 1440.0;
            let unit = StandingUnit {
                wdays: vec![],
                station: stop.station.clone(),
                platform: String::new(),
                from,
                to: from + STAY,
                left_by_train: true,
                waits_for_train: false,
                compositions: vec![],
            };
            (unit, today)
        });
        unit.platform = platform; // (it may be another one than planned)
        let stays = now + unit.to - unit.from;
        let until = if unit.waits_for_train { stays.max(day as f64 * 1440.0 + unit.to) + COUPLE_WAIT } else { stays };
        self.add_unit(&unit, day, new, until)
    }

    /// Nothing happens with a unit but that it goes.
    pub(super) fn update_unit(&mut self, unit: &mut Train, now: f64) {
        if unit.standing.as_ref().is_some_and(|s| now >= s.until) && !self.is_awaited(unit) {
            self.log.push(format!("{}: unit {} ({}) is gone", self.clock, unit.id, unit.composition));
            self.remove(unit, RemoveReason::Finished);
        }
    }

    // -- the clients -------------------------------------------------------------------------

    /// The clients get a unit that stands there now.
    fn tell_unit(&mut self, id: u16) {
        let Some(unit) = self.trains.get(&id) else { return };
        let (spawn, stop) = (self.spawn_message(unit), self.stop_message(unit));
        self.emit(msg::TRAIN_SPAWN, spawn);
        self.emit(msg::TRAIN_STOP, stop);
    }

    /// The unit a train coupled is not a train of its own any more: before the clients make the
    /// longer train.
    pub(super) fn tell_unit_taken(&mut self, train: &mut Train) {
        if let Some((_, id)) = train.changed_with.take_if(|c| c.0 == Change::Couple) {
            self.emit(msg::TRAIN_REMOVE, Data::new().with("trainId", id).with("reason", RemoveReason::Finished as i64));
        }
    }

    /// The unit a train left: once the clients have the shorter train.
    pub(super) fn tell_unit_left(&mut self, train: &mut Train) {
        if let Some((_, id)) = train.changed_with.take_if(|c| c.0 == Change::Split) {
            self.tell_unit(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use super::super::testing::city;

    const GESAMT: &str = "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil";

    fn run(tr: &mut Traffic, minutes: f64) {
        for _ in 0..(minutes * 60.0) as usize {
            tr.clock.advance(1.0);
            tr.update(1.0);
        }
    }

    fn units(tr: &Traffic) -> Vec<(String, u16)> {
        let mut out: Vec<(String, u16)> = tr.trains.values().filter(|t| t.is_unit()).map(|t| (format!("{}/{}", t.stop().unwrap().station, t.leg.as_ref().unwrap().platform), t.id)).collect();
        out.sort();
        out
    }

    fn places(tr: &Traffic) -> Vec<String> {
        units(tr).into_iter().map(|u| u.0).collect()
    }

    /// Monday morning and evening as the list has it. A world that starts in between has the units
    /// that wait, also the one that was left in the night, but none left to go away again.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn units_stand_as_listed() {
        let Some(mut tr) = city(GESAMT, 5.0 * 60.0 + 19.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        run(&mut tr, 1.0);
        assert_eq!(places(&tr), ["HMS/5", "HMS/6", "PB/3"]);
        assert!(units(&tr).iter().all(|u| tr.trains[&u.1].is_hidden() && tr.trains[&u.1].held.is_empty()));
        run(&mut tr, 60.0);
        assert_eq!((places(&tr).len(), tr.stats.formed), (0, [8, 0]), "{:?}", tr.problems);

        let mut tr = city(GESAMT, 21.0 * 60.0).unwrap();
        run(&mut tr, 92.0);
        assert_eq!(places(&tr), ["HMS/5", "HMS/6", "HMS/8", "PB/4"]);
        run(&mut tr, 30.0);
        assert_eq!(places(&tr), ["HMS/5", "HMS/6", "HMS/8"]);

        let mut tr = city(GESAMT, 23.0 * 60.0).unwrap();
        run(&mut tr, 1.0);
        assert!(places(&tr).is_empty());
    }

    /// A unit waits for its train as long as that is on its way, and half an hour for none.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_unit_waits_for_a_late_train() {
        for comes in [true, false] {
            let Some(mut tr) = city(GESAMT, 5.0 * 60.0) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            run(&mut tr, 15.0);
            let unit = units(&tr).into_iter().find(|u| u.0 == "HMS/5").unwrap().1; // until 5:40
            let coming = |tr: &Traffic| -> Vec<u16> {
                let couples = |t: &&Train| Traffic::changes(t).any(|(key, c)| c == Change::Couple && t.stop_at(key).station == "HMS" && t.stop_at(key).platform.as_deref() == Some("5"));
                tr.trains.values().filter(couples).map(|t| t.id).collect()
            };
            let mut held = HashMap::new();
            for _ in 0..80 {
                for id in coming(&tr) {
                    // it stands for an hour
                    let t = tr.trains.get_mut(&id).unwrap();
                    if t.state == State::Dwell && !held.contains_key(&id) {
                        held.insert(id, t.ready_at);
                        t.ready_at = tr.clock.minutes + 60.0;
                    }
                }
                run(&mut tr, 1.0);
                if !comes {
                    for id in coming(&tr) {
                        let _ = tr.remove_by_hand(id);
                        tr.pending.clear();
                    }
                }
                let wait_over = tr.clock.minutes >= 5.0 * 60.0 + 40.5 + COUPLE_WAIT;
                assert_eq!(tr.trains.contains_key(&unit), comes || !wait_over, "{} {held:?}", tr.clock);
                if wait_over && !comes || tr.clock.minutes > 6.0 * 60.0 + 14.0 {
                    break;
                }
            }
            assert!(!comes || !held.is_empty());
        }
    }

    /// The server's own trains drive up to the unit, on sight, and then are as long as both were.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_come_up_to_their_unit() {
        let Some(mut tr) = city(GESAMT, 5.0 * 60.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let (mut coupled, mut on_sight) = (0, 0);
        for _ in 0..(65 * 60 * 2) {
            let before: Vec<(u16, Pos, Vec<CarDraw>)> = tr.trains.values().filter(|t| t.is_unit()).map(|t| (t.id, t.front, t.cars.clone())).collect();
            tr.clock.advance(0.5);
            tr.update(0.5);
            on_sight += tr.events.drain(..).filter(|e| e.0 == msg::ROUTE_SET && e.1.int("onSight") & 2 != 0).count();
            for (id, front, cars) in before.iter().filter(|u| !tr.trains.contains_key(&u.0)) {
                let train = tr.trains.values().find(|t| cars.iter().all(|c| t.cars.iter().any(|x| x.value == c.value))).unwrap_or_else(|| panic!("unit {id} is lost"));
                let rear = tr.rear_of(train, train.length).unwrap();
                assert!(rear.0 == front.0 && (rear.1 - front.1).abs() < 0.6, "{}: {rear:?}, the unit's front {front:?}", train.describe());
                coupled += 1;
            }
            assert_eq!(tr.check_overlaps(), vec![]);
        }
        println!("{coupled} coupled, {on_sight} routes on sight");
        assert!(coupled == 8 && on_sight >= coupled);
    }
}
