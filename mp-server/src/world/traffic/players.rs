//! Player trains: taking over and handing back, position reports, moving back.

use super::driving::Step;
use super::train::{Doors, Player, Report, State, Train};
use super::{RemoveReason, Traffic, PLAYER_BACK, PLAYER_BACK_MAX, WAIT_NEAR, WAIT_SPEED};
use crate::mapdata::SegId;
use crate::world::selfblock::Occupancy;

const PLAYER_STOP_STILL: f64 = 2.0; // s standing still before it counts
const PLAYER_JUMP: f64 = 80.0; // m: a report further ahead than this per report is a jump
const PLAYER_LEFT: f64 = 15.0; // m behind the stop point a player's train has left the stop, whatever the timetable
const PLAYER_PASSED: f64 = 60.0; // m behind the stop point a player's train that moves on has passed the stop
const PLAYER_BACK_SIGNAL: f64 = 0.2; // m: already this far, when that is back before a signal
const PLAYER_BACK_SPEED: f64 = 3.0; // m/s: and no faster
pub(super) const BODY_GAP: f64 = 0.5; // m a player's train stays away from another one at least
const BODY_LOOK: f64 = 500.0; // m ahead of it to look for one
const BODY_INSIDE: f64 = 5.0; // m: deeper inside each other they are there already, it may drive out

impl Traffic {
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
        } else if train.state != State::Dwell || train.exit_behind.is_some() {
            (false, "the train must stand at a stop".to_string())
        } else {
            train.driver = Some(player_id);
            train.player = Player::new(train.odo, train.doors == Doors::Open, train.cab_rear_leads != train.rear_leads);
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
        (train.planned, train.formed_at) = (None, None); // the server does what its player has not done
        train.player.report = None;
        train.player.turning = None;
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
            if !train.turn_pending && train.cab_rear_leads != train.rear_leads {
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
        let Some(train) = self.trains.get(&train_id).filter(|t| t.driver == Some(player_id)) else { return false };
        // the end the player drives from: the track looks the way the train does, or the other way
        let ahead = self.looks_ahead(train, segment);
        let train = self.trains.get_mut(&train_id).unwrap();
        train.player.report = Some(Report { segment, distance, speed: speed.max(0.0), doors });
        train.player.report_new = true;
        if let Some(ahead) = ahead {
            train.cab_rear_leads = if ahead { train.rear_leads } else { !train.rear_leads };
        }
        true
    }

    /// Is (segment, distance) on the way of this train, ahead of it or a little behind, and not
    /// in another train?
    pub fn is_near_route(&self, train_id: u16, segment: SegId, distance: f64) -> bool {
        self.trains.get(&train_id).is_some_and(|t| match self.route_distance(t, segment, distance) {
            // the train ahead may have moved on since the last tick
            Some(ds) if ds > 0.0 => t.odo + ds <= t.player.room_odo + PLAYER_BACK,
            Some(_) if self.distance_behind(t, segment, distance).is_none() => true,
            _ => self.distance_behind(t, segment, distance).is_some_and(|d| d <= t.player.room_back.max(PLAYER_BACK)),
        })
    }

    /// Looks for the trains next to a player's (`room_odo`, `room_back`): it can't be driven
    /// into them, whatever its driver's game reports. The furthest it may move back is
    /// PLAYER_BACK_MAX in all, not each time.
    pub(super) fn look_around(&mut self, train: &mut Train) {
        if !self.keep_apart {
            (train.player.room_odo, train.player.room_back) = (f64::INFINITY, PLAYER_BACK_MAX.max(train.short));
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
        for (seg, s, _) in self.router.along(train.front.1, &train.route) {
            if s > BODY_LOOK || ahead.is_finite() {
                break;
            }
            let near = others(seg).filter(|&(lo, hi)| s + hi > 0.0 && s + lo > -BODY_INSIDE).map(|(lo, _)| s + lo);
            ahead = near.fold(ahead, f64::min);
        }
        let mut back = (PLAYER_BACK_MAX - (train.player.furthest - train.odo)).max(train.short); // (up to its stop point in any case)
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
        train.player.room_odo = train.odo + (ahead - BODY_GAP).max(0.0);
        train.player.room_back = back;
    }

    /// Distance along the train's route from its front to (segment, distance), or None.
    fn route_distance(&self, train: &Train, segment: SegId, distance: f64) -> Option<f64> {
        self.router.along(train.front.1, &train.route).find(|x| x.0 == segment).map(|(_, s, _)| s + distance)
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
        for (seg, s, _) in self.router.along(train.front.1, &train.route) {
            if s > d {
                break;
            }
            let signals = self.layout.route_signals.get(&seg).map_or(&[][..], |v| v.as_slice());
            if let Some(sd) = signals.iter().map(|x| s + x.0).filter(|&sd| sd > 0.0 && sd <= d).reduce(f64::min) {
                return Some(sd);
            }
        }
        None
    }

    /// Does moving back by d metres, less than PLAYER_BACK, take the train back before a signal?
    fn back_before_signal(&self, train: &Train, d: f64) -> bool {
        if d < PLAYER_BACK_SIGNAL {
            return false;
        }
        if train.player.passed_end.is_some_and(|end| end > train.odo - d) {
            return true;
        }
        let (mut at, mut hi, mut left) = (train.trail.len(), train.front.1, d);
        while at > 0 && left > 0.0 {
            at -= 1;
            let seg = train.trail[at];
            let lo = (hi - left).max(0.0);
            if self.layout.route_signals.get(&seg).is_some_and(|v| v.iter().any(|&(x, _)| lo < x && x <= hi)) {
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
    /// put it back before a signal it passed at red (or it rolled back). Returns whether it stands
    /// before a signal again.
    pub(super) fn move_back(&mut self, train: &mut Train, d: f64) -> bool {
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
        let passed = train.player.passed_end.take().filter(|&end| end > train.odo);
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
        end.is_some()
    }

    pub(super) fn update_player_train(&mut self, train: &mut Train, dt: f64, now: f64, occupancy: &mut Occupancy) {
        let real = if self.clock.timescale > 0.0 { dt / self.clock.timescale } else { 0.0 };
        let mut step: Option<Step> = None;
        if train.player.report_new {
            let r = train.player.report.unwrap();
            self.look_around(train);
            let behind = self.distance_behind(train, r.segment, r.distance).or_else(|| self.distance_moved_up(train, r.segment, r.distance));
            let ahead = self.route_distance(train, r.segment, r.distance);
            let room = train.player.room_odo - train.odo;
            let off = match ahead {
                Some(ds) => ds > room + BODY_INSIDE,
                None => behind.is_none(),
            };
            let step = step.insert(Step { off, ..Default::default() });
            match ahead {
                _ if r.speed <= PLAYER_BACK_SPEED
                    && behind.is_some_and(|d| {
                        d <= train.player.room_back && ((PLAYER_BACK..=PLAYER_BACK_MAX).contains(&d) || d < PLAYER_BACK && self.back_before_signal(train, d))
                    }) =>
                {
                    let d = behind.unwrap();
                    step.back_before_signal = self.move_back(train, d).then_some(d);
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
                        // the limits follow the signs as for any train: the AI may take over
                        self.pass_signs(train, 0.0, ds);
                        self.advance(train, ds);
                        step.on = ds;
                        train.player.furthest = train.player.furthest.max(train.odo);
                    }
                }
                _ => {}
            }
            // for the others it stands where it was once it is somewhere else
            train.speed = if train.player.stray_for.is_some() && off { 0.0 } else { r.speed };
            if r.doors != train.player.doors {
                train.player.doors = r.doors;
                train.doors = if r.doors { Doors::Open } else { Doors::Closed };
                if r.doors {
                    self.notify_stop(train);
                } else {
                    self.notify_depart(train);
                    // closed after its time had come: it counts as on its way already, and the
                    // stop it heads for is not the one it leaves
                    if train.state == State::Running {
                        self.notify_stop(train);
                    }
                }
            }
        }
        let speed = train.player.report.map_or(train.speed, |r| r.speed);
        self.watch_stray(train, step.is_some_and(|s| s.off), speed * real, real);
        self.watch_driving(train, step, real);
        train.player.report_new = false;
        train.player.still = if speed < 0.05 { train.player.still + dt } else { 0.0 };
        self.release_behind(train);
        self.watch_idle(train, dt, now);
        self.watch_slow(train, real, now);

        self.plan_change(train);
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
                train.player.passed_end = Some(train.eoa);
                train.eoa = train.odo; // count once; authority goes on from here
            }
            self.plan_ahead(train);
            if self.extend_authority(train, occupancy) || train.eoa - train.odo >= WAIT_NEAR || train.speed >= WAIT_SPEED {
                train.blocked_since = None;
            } else if train.player.passed_end.is_none() {
                self.maybe_replan(train, now, occupancy); // the game changes its player's way too
            }
            if train.odo > train.stop_odo + PLAYER_LEFT {
                (train.short, train.exit_behind) = (0.0, None); // (gone, with its route or without)
            }
            let to_stop = train.target.unwrap_or(f64::INFINITY);
            if train.player.still >= PLAYER_STOP_STILL && train.exit_behind.is_none() && self.is_at_stop(train) {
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
            if self.waits_for_coupling(train, dt, now) {
                return; // its way out is planned for its new length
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

    /// A player's train leaves its stop: towards the next one, or for its next trip from here.
    fn leave_with_player(&mut self, train: &mut Train, now: f64) {
        train.delay = now - train.depart_at;
        self.depart(train);
        if !train.parked && train.state != State::Done {
            self.notify_stop(train); // clients: the next stop
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use mp_proto::msg;
    use super::super::testing::{berlin, city};

    /// Whatever a player's game reports: the train is never put into another one, forwards or
    /// backwards, and moves back only so far in all.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
                touched += usize::from(t.player.room_odo - t.odo < 1.0);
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

    /// A player who closes the doors after the train counts as gone, its time having come, is
    /// still at that stop: the clients must not take the next one as departed from, or its
    /// boards drop the train.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn doors_closed_late_leave_the_next_stop_ahead() {
        let Some(mut tr) = berlin(14.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.5);
            tr.update(0.5);
        };
        for _ in 0..1200 {
            step(&mut tr);
        }
        let id = tr
            .trains
            .values()
            .find(|t| {
                t.state == State::Dwell && !t.parked && !t.is_hidden() && !t.turn_pending && t.has_way_on() && t.stop_index > 0
                    && t.stop_index + 2 < t.trip().unwrap().real.len()
            })
            .expect("a train at a stop on its way")
            .id;
        assert!(tr.take_over(id, 1).0);
        let at = tr.trains[&id].front;
        tr.player_report(id, 1, at.0, at.1, 0.0, true);
        step(&mut tr);
        let now = tr.clock.minutes;
        let train = tr.trains.get_mut(&id).unwrap();
        (train.depart_at, train.ready_at) = (now, now);
        tr.events.clear();
        step(&mut tr);
        assert_eq!(tr.trains[&id].state, State::Running, "it counts as gone with its doors open");
        tr.player_report(id, 1, at.0, at.1, 0.0, false);
        step(&mut tr);
        // as the clients keep it: TRAIN_STOP names the stop, TRAIN_DEPART says it has left that one
        let (mut stop, mut departed) = (None, false);
        for (kind, d) in tr.events.iter().filter(|e| e.1.int("trainId") == id as i64) {
            match *kind {
                msg::TRAIN_STOP => (stop, departed) = (Some(d.int("stopIndex")), false),
                msg::TRAIN_DEPART => departed = true,
                _ => {}
            }
        }
        assert_eq!(stop, Some(tr.stop_message(&tr.trains[&id]).int("stopIndex")));
        assert!(!departed, "the stop it is on its way to counts as departed");
    }

    /// The speed signs a player's train passes count for it. Else the AI that takes it over
    /// keeps a limit the train left long ago: the 15 of the dead end at Warschauer Straße.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_players_train_follows_the_speed_signs() {
        let Some(mut tr) = berlin(14.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.5);
            tr.update(0.5);
        };
        let slow = |t: &Train| t.sign_limit.is_some_and(|v| v < 16.0 * super::super::KMH);
        let mut found = None;
        for _ in 0..(20 * 120) {
            step(&mut tr);
            let there = |t: &&Train| {
                t.state == State::Dwell && !t.is_hidden() && !t.turn_pending && slow(t) && t.stop().is_some_and(|s| s.station == "WA")
            };
            found = tr.trains.values().find(there).map(|t| t.id);
            if found.is_some() {
                break;
            }
        }
        let id = found.expect("a train at Warschauer Straße that came in past a 15 sign");
        assert!(tr.take_over(id, 1).0);
        let from = tr.trains[&id].odo;
        for _ in 0..2400 {
            let t = &tr.trains[&id];
            if t.odo - from > 600.0 {
                break;
            }
            // 6 m on along its way
            let (mut left, mut at) = (t.front.1 + 6.0, t.front);
            for &seg in &t.route {
                at = (seg, left.min(tr.router.length(seg)));
                left -= tr.router.length(seg);
                if left <= 0.0 {
                    break;
                }
            }
            tr.player_report(id, 1, at.0, at.1, 12.0, false);
            step(&mut tr);
        }
        let train = &tr.trains[&id];
        assert!(train.odo - from > 600.0, "driven {:.0} m", train.odo - from);
        assert!(!slow(train), "still under {:?} m/s", train.sign_limit);
    }

    /// A player who passed a red signal is put back before it by the client: the server's
    /// train goes back too, still has no route there, and goes on once the signal clears.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
                assert!(t.player.passed_end.is_none());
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
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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

    /// A player's train is routed the other way at once too; everyone sees it turn when the
    /// player changes ends.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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

    /// The next trip begins when it is due and the way out is set for it, also while the player
    /// still sits in the old cab: that is the one everyone sees until the player changes ends.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn the_next_trip_does_not_change_a_players_cab() {
        let Some(mut tr) = city("Hamburg", 7.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        tr.idle_takeover = 0.0;
        let mut players: HashMap<u16, (super::super::Pos, bool, usize)> = HashMap::new(); // where, which end led, trip
        let mut stations = HashSet::new(); // one player each: the way out of one that stays keeps the next one in
        let (mut routed, mut begun) = (HashSet::new(), HashSet::new());
        for _ in 0..(40 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            let turning = |t: &&Train| t.state == State::Dwell && t.turn_pending && !t.is_hidden() && !tr.rear_past_signal(t, 30.0);
            let new: Vec<u16> = tr.trains.values().filter(turning).filter(|t| !players.contains_key(&t.id)).map(|t| t.id).collect();
            for id in new {
                let station = tr.trains[&id].stop().unwrap().station.clone();
                if !stations.contains(&station) && tr.take_over(id, id).0 {
                    stations.insert(station);
                    let t = &tr.trains[&id];
                    players.insert(id, (t.front, t.rear_leads, t.trip_index));
                }
            }
            for (&id, &(front, led, trip)) in &players {
                tr.player_report(id, id, front.0, front.1, 0.0, true);
                let t = &tr.trains[&id];
                assert_eq!(t.cab_rear_leads, led, "train {id}: nobody changed ends");
                let shown = tr.snapshot().into_iter().find(|s| s.0 == id).unwrap();
                assert!(shown.1 == front.0 && (shown.2 - front.1).abs() < 0.01 && shown.4 == led, "train {id}: {shown:?} {front:?}");
                if t.rear_leads != led && !t.signal_routes.is_empty() {
                    routed.insert(id);
                }
                if t.trip_index != trip {
                    begun.insert(id);
                }
            }
        }
        println!("{} players at {stations:?}, {} with a way out, {} next trips", players.len(), routed.len(), begun.len());
        assert!(players.len() >= 2 && routed.len() == players.len() && begun.len() == players.len(), "{players:?} {routed:?} {begun:?}");
        for (&id, &(_, led, _)) in &players {
            let other = tr.trains[&id].front;
            tr.player_report(id, id, other.0, other.1, 0.0, true);
            assert_eq!(tr.trains[&id].cab_rear_leads, !led, "train {id}: now its player has");
        }
    }
}
