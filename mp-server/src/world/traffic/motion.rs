//! How trains move: speed limits, signs, driving, switches they set themselves, changing
//! direction.

use super::train::Train;
use super::{Traffic, END_TO_BOGIE, KMH, PLAYER_BACK, PLAYER_BACK_MAX, SIGNAL_MARGIN, STOPS_SHORT};
use crate::mapdata::SegId;

pub(super) const BRAKE: f64 = 0.8; // m/s2, service braking used for planning
const CREEP: f64 = 1.0; // m/s: final approach speed to a stop point
pub(super) const PASS_REACHED: f64 = 15.0; // m before a stop point a passing train counts as there (TrainAIController._driveRaw)
const SWITCH_BEFORE: f64 = 5.0; // m before the end of the segment a train stops to set the switch behind it (TrainAIController._driveToLocation)
const SWITCH_BEFORE_TRAILING: f64 = 25.0; // m: the same where only the way back is set wrong
const SWITCH_SET: f64 = 3.0; // s it stands before it sets the switch
const SWITCH_WAIT: f64 = 5.0; // s it stands on after that
const LIMIT_AHEAD: f64 = 8.0; // m: a lower limit is reached this far before it starts

/// What a sign or main signal does to a train's limit when one of its bogies gets there.
#[derive(Debug, Clone, Copy)]
pub(super) struct LimitChange {
    /// of the train's front, when the bogie is there
    pub(super) odo: f64,
    pub(super) kind: LimitKind,
    part: TrainPart,
    /// a higher limit counts from the first bogie on, not from the last one
    pub(super) immediate: bool,
    pub(super) limit: Option<f64>,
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
pub(super) enum LimitKind {
    /// main signals and the boards that belong to them
    Signal,
    Sign,
    TempSign,
}

/// A speed limit sign or signal board on a segment.
#[derive(Debug, Clone, Copy)]
pub(super) struct SignLimit {
    pub(super) distance: f64,
    /// km/h
    pub(super) limit: f64,
    pub(super) kind: LimitKind,
    pub(super) immediate: bool,
    pub(super) supersedes: bool,
}

/// Is limit `new` higher than `current`? (None = no limit)
fn raises(current: Option<f64>, new: Option<f64>) -> bool {
    match (current, new) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(c), Some(n)) => n > c,
    }
}

impl Traffic {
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
    pub(super) fn set_switch(&mut self, train: &mut Train, now: f64) {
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
    pub(super) fn allowed_speed(&self, train: &Train, dt: f64) -> (f64, f64) {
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
    pub(super) fn pass_signs(&self, train: &mut Train, s_before: f64, s_after: f64) {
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
    pub(super) fn advance(&mut self, train: &mut Train, ds: f64) {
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
    pub(super) fn reverse(&mut self, train: &mut Train) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use super::super::testing::changed_city;
    use crate::gamedata::GameData;
    use crate::mapdata::MapData;

    /// A map can have the AI pass an aspect slower than the signal says (speedLimitAI).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
}
