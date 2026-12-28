//! When a route may be set: the game's rules for it (clearance.rs), login, reserved
//! platforms, and which train goes first.

use std::sync::Arc;

use rand::Rng;

use super::train::{State, StopKey, StopPoint, Train};
use super::{Traffic, ROUTE_SET_MARGIN, SIGNAL_MARGIN, STOPS_SHORT};
use crate::mapdata::SegId;
use crate::world::clearance::{self, Rule};
use crate::world::routing::{Piece, Pos};
use crate::world::selfblock::Occupancy;

const LOGIN_RANGE: f64 = 1000.0; // m before a signal a login trigger counts for it (RouteSection.initialize)

impl Traffic {
    /// Why the game would not set the routes of the block from s_from to s_to now
    /// (ControlCenter.updateRouteSectionClearance, RouteSection.canSetRoute), or None.
    pub(super) fn clearance_denied(&mut self, train: &mut Train, s_from: f64, s_to: f64, pieces: &[Piece], occupancy: &Occupancy) -> Option<&'static str> {
        let signals = self.block_route_signals(train, s_from, s_to);
        let &(s_first, _) = signals.first()?;
        let now = self.clock.minutes;
        if self.layout.clearance.sequential && train.signal_routes.iter().any(|e| e.clear_at - ROUTE_SET_MARGIN / 60.0 > now) {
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
    pub(super) fn too_many_blocks(&self, train: &Train, s_from: f64, s_to: f64) -> bool {
        self.layout.clearance.max_blocks_ahead.is_some_and(|max| {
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
        let auto_block = self.map.signals[sig].auto_block && self.layout.clearance.sequential; // ignoresClearanceETA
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
            if let Some((lo, hi)) = rule.as_ref().and_then(|r| r.departure_delay).or(self.layout.clearance.departure_delay) {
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
            if rule.approach_distance.is_some_and(|d| s_sig > d + train.speed * self.layout.clearance.routing_time[sig]) {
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
        if self.layout.logins.is_empty() || !self.pos_at(train, s_sig).is_some_and(|pos| self.is_independent(pos)) {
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
            let (login, main) = (last(self.layout.logins.get(&seg)), last(self.layout.end_signals.get(&seg)));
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
    pub(super) fn destination(&self, train: &Train, s: f64, sig: usize) -> Option<String> {
        if !self.map.signals[sig].name.as_deref().is_some_and(|n| self.layout.clearance.asks_destination(n)) {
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
        if !self.layout.clearance.has_rules(name) {
            return None;
        }
        let limit = *self.section_ends(train, s_sig, clearance::MATCH_LOOKAHEAD_SECTIONS).last()?;
        let along = self.signals_along(train, s_sig + 0.01, limit + 0.01);
        let path: Vec<&str> = along.iter().filter_map(|x| self.map.signals[x.1].name.as_deref()).collect();
        self.layout.clearance.rule(name, &train.recent_signals, &path, self.destination(train, s_sig, sig).as_deref()).cloned()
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
            self.layout.clearance.blocks.iter().position(|block| block.iter().any(|m| Some(m.as_str()) == name))
        };
        self.signals_along(train, a, b).into_iter().filter_map(|x| Some((block_of(x.1)?, x.1, x.2))).collect()
    }

    /// InterlockingManager._allowsDirectionBlocks: no other train holds a block this route
    /// enters while it runs through the block the other way.
    fn direction_block_denied(&self, train: &Train, s_sig: f64) -> Option<&'static str> {
        if self.layout.clearance.blocks.is_empty() {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use super::super::testing::{berlin, city};
    use super::super::train::RouteEntry;
    use super::super::INDEPENDENT;
    use crate::mapdata::MapData;

    /// Routes are set as the game sets them: one after the other, each when the one before
    /// shows, and a signal with an approach distance only once the train is that close.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
                    if let Some(approach) = tr.layout.clearance.max_approach(&name).filter(|_| state == State::Running) {
                        let d = e.odo - odo;
                        // the route out of the platform the train runs into comes earlier
                        let entered = t.target.is_some_and(|stop| {
                            stop < d && tr.route_signals_between(t, odo - t.odo, stop) == 0 && tr.route_signals_between(t, stop + 0.5, e.odo - t.odo - 0.5) == 0
                        });
                        if entered {
                            continue;
                        }
                        assert!(d <= approach + speed * (tr.layout.clearance.routing_time[sig] + 1.0) + 1.0, "train {} {name}: route set {d:.0} m ahead", t.id);
                        checked += 1;
                    }
                    // shown after the routing time, not before the train's previous route
                    let routing = tr.layout.clearance.routing_time[sig] / 60.0;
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

    /// Track without routes: the signal behind it clears once the train has reached the login
    /// trigger before it (RouteSection.canSetRoute).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
        tr.layout.logins.insert(login.0, vec![login.1]);
        assert!(!tr.waits_for_login(&train, s_sig), "only on track without routes");
        let signal = tr.pos_at(&train, s_sig).unwrap();
        let mut map = MapData::load(std::path::Path::new(&tr.map.source)).unwrap();
        let everywhere = crate::mapdata::Channel { start: Some(INDEPENDENT), distances: vec![], values: vec![] };
        map.segments.get_mut(&signal.0).unwrap().channels.insert("OperationMode".into(), everywhere);
        tr.map = Arc::new(map);
        assert!(tr.waits_for_login(&train, s_sig), "150 m before the trigger");
        tr.layout.logins.insert(login.0, vec![login.1 - 160.0]);
        assert!(!tr.waits_for_login(&train, s_sig), "behind the trigger");
    }

    /// Hamburg has no interlocking, but routes are set at most 3 blocks ahead of a train.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn hamburg_sets_routes_three_blocks_ahead() {
        let Some(mut tr) = city("Hamburg", 7.25 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        assert_eq!(tr.layout.clearance.max_blocks_ahead, Some(3));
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
        assert!(berlin(7.0 * 60.0).is_none_or(|b| b.layout.clearance.max_blocks_ahead.is_none()), "Berlin has an interlocking");
    }

    /// A direction block also holds back trains at signals without an interlocking route
    /// (InterlockingManager.allowsClearance asks it first): Kfo#R1 against a train from Wt.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
        assert!(!tr.layout.clearance.has_rules("Kfo#R1"));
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
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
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
}
