//! At a stop: arriving, doors and passengers, leaving, changing ends.

use rand::Rng;

use super::planning::NextStop;
use super::train::{Doors, Exit, Leg, State, StopKey, Train};
use super::{RemoveReason, Traffic, DEPARTURE_SIGNAL_RANGE, INDEPENDENT, REPLAN_ETA, TURN_ACTIVATE, TURN_DEACTIVATE, WALK_SPEED};
use crate::gamedata::Stop;
use crate::world::routing::Pos;
use crate::world::selfblock::Occupancy;

const MIN_DWELL: f64 = 8.0; // s at stops with doors, none without (TrainAIController.updateWaitForDeparture)
const LEAVE_EARLY: f64 = 1.5; // min before the departure that trains without boarding passengers may leave
const DEPARTURE_SIGNAL_RANGE_INDEPENDENT: f64 = 50.0; // m: the same on track without routes
const WALK_FAST: f64 = 3.0; // s the walk takes at most at stops with fastTurnAround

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

impl Traffic {
    /// Leave the current stop towards the next one.
    pub(super) fn depart(&mut self, train: &mut Train) {
        let left = train.leg.as_ref().map(|l| l.stop).filter(|&k| train.state == State::Dwell && k == train.stop_key());
        let exit = left.and_then(|stop| Some((stop, train.exit_departure(stop)?)));
        self.leave(train);
        train.exit = exit.filter(|_| train.state != State::Dwell).and_then(|(stop, departure)| {
            let signal = self.signals_along(train, 0.0, f64::MAX).into_iter().find(|x| x.2 && self.ends_section_of(train, x.0, x.1))?;
            Some(Exit { stop, departure, signal_odo: train.odo + signal.0 })
        });
        if train.state != State::Dwell {
            train.passed_stop = left.map(|stop| (stop, train.odo));
            train.left = left.map(|stop| (stop, self.clock.minutes));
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
    pub(super) fn schedule_preclear(&self, train: &mut Train) {
        train.ahead_from = f64::MIN;
        // the route out may be set from the longest departure signal delay before the
        // departure on; the delay of its own route decides (clearance_denied)
        if train.stop().is_some_and(|s| !s.stop_at_station && !s.wait_for_departure) {
            train.preclear_at = Some(f64::NEG_INFINITY); // it doesn't wait for its time
            return;
        }
        let delay = self.layout.clearance.max_departure_delay();
        train.preclear_at = Some(if delay > 0.0 { train.depart_at - delay / 60.0 } else { f64::NEG_INFINITY });
    }

    /// The stop the train leaves for next, without moving the timetable pointer; None at
    /// the end of the chain or when the next trip starts where it stands.
    pub(super) fn peek_next_stop(&self, train: &Train) -> Option<StopKey> {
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
    pub(super) fn next_trip_starts_at_once(&self, train: &Train) -> bool {
        let opens = train.stop().is_some_and(|s| s.open_doors);
        (train.doors == Doors::Open || (train.doors == Doors::Closed && opens && !train.boards_at_stop())) && self.next_trip_boards_here(train)
    }

    /// min a train stands at least at a stop with doors, also where they stay shut
    /// (TrainAIController.updateWaitForDeparture: boardingTime).
    pub(super) fn min_dwell(stop: &Stop) -> f64 {
        if stop.open_doors && stop.stop_at_station { MIN_DWELL / 60.0 } else { 0.0 }
    }

    /// Is it time to leave the stop, whatever the signal shows
    /// (TrainAIController.updateWaitForDeparture)? A service run, a train at or behind the last
    /// passenger stop of its trip or at a stop without doors leaves up to 1.5 min early; one
    /// that doesn't stop here for the timetable does not wait at all.
    pub(super) fn time_to_leave(&self, train: &Train, now: f64) -> bool {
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
    pub(super) fn is_independent(&self, pos: Pos) -> bool {
        self.map.segments.get(&pos.0).is_some_and(|s| s.operation_mode(pos.1) == Some(INDEPENDENT))
    }

    /// Does the next main signal within 250 m (where the switches lead now) let the train
    /// leave? The doors stay open until then. Not asked at the end of a trip. The server sets
    /// routes only up to the next stop, so a signal behind that one doesn't count.
    pub(super) fn signal_lets_leave(&self, train: &Train, now: f64) -> bool {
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
            for &(d, sig) in self.layout.route_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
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
    pub(super) fn wait_for_signal(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) -> bool {
        if train.signal_wait.is_none() {
            self.stats.signal_waits += 1;
        }
        let since = *train.signal_wait.get_or_insert(now);
        self.replan_at_stop(train, now, occupancy);
        if now < train.depart_at || self.waits_for_timetable(train, now) {
            train.signal_wait = Some(now);
        } else if self.is_stuck(train, since, now) {
            self.remove(train, RemoveReason::Stuck);
            return true;
        }
        false
    }

    /// At a stop with the signal out of it at stop: another platform at the next one may be free.
    pub(super) fn replan_at_stop(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) {
        let set_to_stop = train.target.is_some_and(|t| train.eoa - train.odo >= t - 0.5);
        if now >= train.depart_at - REPLAN_ETA && train.next_leg.is_some() && !set_to_stop {
            self.maybe_replan(train, now, occupancy);
        }
    }

    /// Does the train leave its stop the other way? (Its next leg starts reversed.)
    pub(super) fn needs_turn(&mut self, train: &Train) -> bool {
        let Some(key) = self.way_on(train) else { return false };
        let spec = self.spec_of(train, key);
        self.plan_leg_to(train, &spec, true, None).is_some_and(|l| l.reverse_first)
    }

    /// Change ends at the stop when the next leg starts the other way: the front goes to the
    /// other end now, so the routes out can be set. An AI driver leaves the cab TURN_DEACTIVATE
    /// after arriving (the clients see the turn then), and the train leaves no earlier than the
    /// driver can walk to the other end and set up the cab. Players do that when they like.
    pub(super) fn turn_at_stop(&mut self, train: &mut Train, now: f64) -> bool {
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
            self.change_formation(train);
            let leaves = train.stopped_since.unwrap_or(now) + TURN_DEACTIVATE / 60.0;
            Self::change_cab(train, now.max(leaves));
        }
        true
    }

    /// Changes the direction of a train where it stands, which may be short of its stop point.
    fn reverse_at_stop(&mut self, train: &mut Train) {
        let short = (train.stop_odo - train.odo).max(0.0);
        let exit = self.exit_passed(train, short);
        let up_to_stop = self.reversed_ahead(train, short + self.room_to_couple(train));
        self.reverse(train);
        train.short = short;
        train.exit_behind = exit.map(|x| train.odo - x);
        train.trail.splice(0..0, up_to_stop); // where it goes if it moves up
    }

    /// The AI driver leaves the cab at `at` and walks to the other one.
    pub(super) fn change_cab(train: &mut Train, at: f64) {
        let fast = train.stop().is_some_and(|s| s.fast_turn_around);
        let walk = (train.length / WALK_SPEED).min(if fast { WALK_FAST } else { f64::INFINITY });
        train.cab_change_at = at;
        train.turning_until = at + (walk + TURN_ACTIVATE) / 60.0;
        train.ready_at = train.ready_at.max(train.turning_until);
    }

    pub(super) fn arrive(&mut self, train: &mut Train, now: f64) {
        train.state = State::Dwell;
        train.speed = 0.0;
        train.stopped_since = Some(now);
        train.arrived_leads = train.rear_leads;
        if let Some((from, at)) = train.left.take() {
            if train.driver.is_none() {
                self.learn_run(train, from, train.stop_key(), now - at);
            }
        }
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

    // -- doors and passengers ------------------------------------------------------------

    /// Percent boarding at the current stop.
    pub(super) fn boarding(&self, train: &mut Train) -> f64 {
        passenger_coeff(self.clock.minute_of_day()) * BOARD_MAX * train.rng.gen_range(0.5..1.5)
    }

    pub(super) fn open_doors(&mut self, train: &mut Train, leaving: bool) {
        if leaving {
            let share = if !train.carries_on() { 1.0 } else { train.rng.gen_range(LEAVE_SHARE.0..LEAVE_SHARE.1) };
            train.load = (train.load * (1.0 - share)).max(0.0);
        }
        train.doors = Doors::Open;
        self.notify_stop(train);
    }

    pub(super) fn close_doors(&mut self, train: &mut Train, now: f64) {
        // at the end of a trip nobody boards: the next one takes on its passengers itself
        if train.carries_on() {
            let b = self.boarding(train);
            train.load = (train.load + b).min(100.0);
        }
        train.doors = Doors::Closing;
        train.closing_until = now + train.door_time / 60.0;
        self.notify_depart(train);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use super::super::motion::{BRAKE, PASS_REACHED};
    use super::super::testing::{berlin, changed_city, city};
    use super::super::{ACCEL, KMH, SIGNAL_MARGIN};
    use crate::gamedata::{GameData, Timetable};
    use crate::mapdata::MapData;

    /// Hamburg, 17:25: the timetable turns the train at BT/1, on the way to LU/1. The game follows
    /// it, 48 km the other way round to BA/1. From there no way leads on in that direction, so it
    /// stays there (until it counts as stuck, which only the server has).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
        assert!((stayed - super::super::JAM_LIMIT).abs() < 30.0, "{stayed}");
        assert_eq!((tr.stats.unroutable, tr.stats.removed_stuck), (0, 1));
    }

    /// Without continueToFollowup another train runs the next trip.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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

    /// A train in a siding whose next trip starts at a platform stays there until shortly before:
    /// the signal out of it waits for 1.5 min before the departure, and the routes are set at most
    /// 4 min ahead (ControlCenterTrip._createRouteSectionsTo). It ran at once and stood at the
    /// platform for 10 minutes.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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

    /// Doors close only when it is time (at least 8 s after arriving, at most 1.5 min early and
    /// only where the game allows it) and the next signal is clear.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_are_driven_as_by_the_game_berlin() {
        let Some(tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let n = drive_as_the_game(tr, 40);
        assert!(n[0] > 200 && n[1] > 10 && n[3] > 10 && n[4] > 0, "{n:?}");
    }

    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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

    /// Only templates that no day plan uses have stops with fastTurnAround, so set it here.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
}
