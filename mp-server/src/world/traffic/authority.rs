//! Which track trains stand on and have reserved, how far each may move (the end of its
//! authority), and what its routes lock and release.

use std::collections::HashMap;

use super::train::{Held, State, StopKey, Train};
use super::{Traffic, END_TO_BOGIE, PAST_EXIT, SIGNAL_MARGIN};
use crate::mapdata::SegId;
use crate::world::clearance;
use crate::world::crossings::Lock;
use crate::world::routing::{Piece, Pos};
use crate::world::selfblock::{taken, Occupancy};

const ON_SIGHT_GAP: f64 = 10.0; // m a train on sight stops behind the one on its track (own value: the game has none)
const SIGNAL_AT_STOP: f64 = 20.0; // m: a signal this close before a stop point belongs to the stop
const GONE: u16 = u16::MAX; // the owner of locks of removed trains

pub(super) fn conflicts(pieces: &[Piece], occupancy: &Occupancy, own_id: Option<u16>) -> Option<u16> {
    for &(seg, lo, hi) in pieces {
        if let Some(list) = occupancy.get(&seg) {
            for &(olo, ohi, tid) in list {
                if Some(tid) != own_id && lo < ohi - 0.01 && olo < hi - 0.01 {
                    return Some(tid);
                }
            }
        }
    }
    None
}

impl Traffic {
    // -- occupancy and reservations ------------------------------------------------------

    /// The track under the train.
    fn stands_on(&self, train: &Train) -> Vec<Piece> {
        let under = self.router.tail_of(train.front, &train.trail, train.length);
        under.into_iter().map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi)).collect()
    }

    /// Physical pieces a train occupies or has reserved.
    pub(super) fn train_pieces(&self, train: &Train) -> Vec<Piece> {
        let mut pieces = self.stands_on(train);
        pieces.extend(train.reserved.iter().map(|&(s, lo, hi, _)| (s, lo, hi)));
        pieces
    }

    pub(super) fn occupancy(&self, extra: Option<&Train>) -> Occupancy {
        let mut occ: Occupancy = HashMap::new();
        for train in self.trains.values().chain(extra) {
            for (seg, lo, hi) in self.train_pieces(train) {
                occ.entry(seg).or_default().push((lo, hi, train.id));
            }
        }
        occ
    }

    /// Physical pieces of the route between route distances s_from and s_to, with the
    /// odometer value where the front leaves each piece.
    pub(super) fn pieces_along(&self, train: &Train, s_from: f64, s_to: f64) -> Vec<(SegId, f64, f64, f64)> {
        let mut out = Vec::new();
        let mut s = -train.front.1;
        for &seg in &train.route {
            let length = self.router.length(seg);
            let (a, b) = (s_from.max(s), s_to.min(s + length));
            if b > a + 1e-6 {
                let (lo, hi) = (a - s, b - s);
                let (cseg, clo) = self.router.canonical(seg, lo);
                let (_, chi) = self.router.canonical(seg, hi);
                out.push((cseg, clo.min(chi), clo.max(chi), train.odo + b));
            }
            s += length;
            if s >= s_to {
                break;
            }
        }
        out
    }

    /// Route distance of the next block boundary after s_from: a main signal, a stop point
    /// or the end of the route. Returns (distance, is_signal).
    pub(super) fn next_boundary(&self, train: &Train, s_from: f64) -> (f64, bool) {
        let mut s = -train.front.1;
        let end = train.stop_points().last().map_or_else(|| self.route_length(train), |p| p.s);
        let limit = train.stop_after(s_from + 0.5).unwrap_or(end);
        for &seg in &train.route {
            for &(d, _) in self.layout.route_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                let sd = s + d;
                if sd > s_from + SIGNAL_MARGIN + 1.0 && sd <= limit - SIGNAL_AT_STOP {
                    return (sd, true);
                }
            }
            s += self.router.length(seg);
            if s > limit {
                break;
            }
        }
        (limit, false)
    }

    pub(super) fn route_length(&self, train: &Train) -> f64 {
        train.route.iter().map(|&s| self.router.length(s)).sum::<f64>() - train.front.1
    }

    /// Extend the movement authority by one block if it is free.
    fn request_authority(&mut self, train: &mut Train, occupancy: &mut Occupancy) -> bool {
        let s_eoa = train.eoa - train.odo;
        let (mut s_end, mut is_signal) = self.next_boundary(train, s_eoa.max(0.0));
        if s_end <= s_eoa + 0.5 {
            train.blocked_by = None;
            train.waiting_for = None;
            return false;
        }
        if self.too_many_blocks(train, s_eoa.max(0.0), s_end) {
            // asked first: it spares the look at the track most of the time
            train.blocked_by = None;
            if train.waiting_for != Some("maxBlocksAhead") {
                *self.stats.route_waits.entry("maxBlocksAhead").or_default() += 1;
            }
            train.waiting_for = Some("maxBlocksAhead");
            return false;
        }
        let mut pieces = self.pieces_along(train, s_eoa.max(0.0), s_end);
        let bare = |pieces: &[(SegId, f64, f64, f64)]| -> Vec<Piece> { pieces.iter().map(|&(s, lo, hi, _)| (s, lo, hi)).collect() };
        let mut plain = bare(&pieces);
        let blocker = conflicts(&plain, occupancy, Some(train.id));
        train.blocked_by = blocker;
        if blocker.is_some() {
            let Some(end) = self.on_sight_end(train, s_eoa.max(0.0), s_end) else { return false };
            pieces = self.pieces_along(train, s_eoa.max(0.0), end);
            plain = bare(&pieces);
            if conflicts(&plain, occupancy, Some(train.id)).is_some() {
                return false; // the track before that train is not free either
            }
            (s_end, is_signal) = (end, false);
        }
        let extra = self.block_locks(train, s_eoa.max(0.0), s_end);
        let extra_locks: Vec<Lock> = extra.iter().map(|l| l.0).collect();
        let (route_track, route_locks) = self.whole_routes(train, s_eoa.max(0.0), s_end);
        let conflict = self.lock_conflict(train.id, &plain, &extra_locks);
        let conflict = conflict.or_else(|| match blocker {
            // on sight: the other train is on the track, but no route may be locked there
            // (RouteSection.canSetRoute, ControlCenter.canLockRoute)
            Some(other) => {
                let whole: Vec<Piece> = route_track.iter().copied().chain(route_locks.iter().map(|l| l.0)).collect();
                self.held_by_others(&whole, train.id, &[]).then_some(other)
            }
            None => self.lock_conflict(train.id, &route_track, &route_locks),
        });
        if let Some(other) = conflict {
            let why = if self.held_by_others(&plain, train.id, &[]) { "track locked" } else { "flank or crossing locked" };
            if train.waiting_for != Some(why) {
                *self.stats.route_waits.entry(why).or_default() += 1;
            }
            train.blocked_by = Some(other);
            train.waiting_for = Some(why);
            return false;
        }
        let waiting = self.clearance_denied(train, s_eoa.max(0.0), s_end, &plain, occupancy);
        if waiting.is_some() && waiting != train.waiting_for {
            *self.stats.route_waits.entry(waiting.unwrap()).or_default() += 1;
        }
        train.waiting_for = waiting;
        if waiting.is_some() {
            return false;
        }
        for &(s, lo, hi, _) in &pieces {
            occupancy.entry(s).or_default().push((lo, hi, train.id));
        }
        train.reserved.extend(pieces);
        for (&(seg, lo, hi), protection) in plain.iter().map(|p| (p, false)).chain(extra.iter().map(|l| (&l.0 .0, l.0 .1))) {
            self.locks.entry(seg).or_default().push((lo, hi, train.id, protection));
        }
        let odo = train.odo;
        train.locks.extend(extra.into_iter().map(|(lock, s)| (lock, odo + s)));
        let known = train.signal_routes.len();
        train.on_sight_now = blocker.is_some();
        self.set_routes(train, s_eoa, s_end);
        train.on_sight_now = false;
        if train.signal_routes.len() > known {
            self.upgrade_aspects(train, known, s_end);
        }
        train.eoa = train.odo + s_end;
        train.eoa_is_signal = is_signal;
        true
    }

    /// The block from s_from to s_to belongs to the last route into a stop with allowOnSight, and
    /// a train is on it: how far this one may go, to ON_SIGHT_GAP behind that train. The game
    /// leaves it to the driver to stop there; here the trains must not run into each other.
    fn on_sight_end(&mut self, train: &Train, s_from: f64, s_to: f64) -> Option<f64> {
        let points = train.stop_points();
        let stop = points.iter().find(|p| p.s >= s_to - 0.01).filter(|p| train.stop_at(p.key).allow_on_sight)?;
        if self.route_signals_between(train, s_to - 0.5, stop.s - SIGNAL_AT_STOP) > 0 {
            return None;
        }
        self.physical_occupancy(train);
        let physical = self.physical.as_ref().unwrap();
        let mut body = f64::INFINITY;
        let mut s = -train.front.1;
        for &seg in &train.route {
            let length = self.router.length(seg);
            let (a, b) = (s_from.max(s), s_to.min(s + length));
            if b > a {
                let (cseg, from) = self.router.canonical(seg, a - s);
                let (_, to) = self.router.canonical(seg, b - s);
                for &(lo, hi, id) in physical.get(&cseg).into_iter().flatten() {
                    if id != train.id && lo < from.max(to) - 0.01 && from.min(to) < hi - 0.01 {
                        let near = if to >= from { (lo - from).max(0.0) } else { (from - hi).max(0.0) };
                        body = body.min(a + near);
                    }
                }
            }
            s += length;
            if s >= s_to {
                break;
            }
        }
        // the signals of these routes have to be before its end
        let last = self.block_route_signals(train, s_from, s_to).last().map_or(s_from, |x| x.0.max(s_from));
        Some(body - ON_SIGHT_GAP).filter(|end| end.is_finite() && *end > last + 1.0)
    }

    pub(super) fn release_behind(&self, train: &mut Train) {
        let tail_odo = train.odo - train.length;
        train.reserved.retain(|p| p.3 > tail_odo);
        train.locks.retain(|l| l.1 > tail_odo);
        train.signal_routes.retain(|e| e.odo > tail_odo);
        let now = self.clock.minutes;
        for h in train.held.iter_mut().filter(|h| !h.turned && h.left_at.is_none() && h.end_odo <= tail_odo + END_TO_BOGIE) {
            h.left_at = Some(now);
        }
        if train.held.iter().any(|h| h.turned && h.left_at.is_none()) {
            // one after the other from the start of the route, as the game checks them
            // (RouteSection._checkHasTrainLeftAnySubsection)
            let on = self.stands_on(train);
            for h in train.held.iter_mut().filter(|h| h.turned && h.left_at.is_none()) {
                if h.pieces.iter().any(|p| on.iter().any(|o| o.0 == p.0 && o.1.max(p.1) < o.2.min(p.2) - 0.01)) {
                    break;
                }
                h.left_at = Some(now);
            }
        }
        // the track of the parts just left is free although the tail may still be in the same
        // segment (a train parked just clear of a switch); `held` keeps it a moment longer
        let cut = train.held.iter().filter(|h| !h.turned && h.left_at.is_some()).map(|h| h.end_odo).fold(f64::MIN, f64::max);
        train.reserved.retain(|p| p.3 > cut);
        for (seg, lo, hi, end) in train.reserved.iter_mut() {
            let rest = *end - cut;
            if rest >= *hi - *lo {
                continue;
            }
            let Some(&directed) = train.trail.iter().rev().find(|&&s| self.router.canonical(s, 0.0).0 == *seg) else { continue };
            if directed == *seg {
                *lo = *hi - rest;
            } else {
                *hi = *lo + rest;
            }
        }
        train.held.retain(|h| self.still_held(h));
    }

    /// Is a train only held up by one that waits for its departure time, or by trains that
    /// wait behind such a one? The game lets it wait as long as that takes. Not behind a
    /// parked train: that one may stand there until the morning.
    pub(super) fn waits_for_timetable(&self, train: &Train, now: f64) -> bool {
        if train.exit().is_some_and(|e| e.departure > now) {
            return true; // in a siding, for its next trip
        }
        let mut seen = vec![train.id];
        let mut next = train.blocked_by;
        while let Some(o) = next.filter(|id| !seen.contains(id)).and_then(|id| self.trains.get(&id)) {
            if o.exit().is_some_and(|e| e.departure > now) {
                return true;
            }
            if o.state == State::Dwell && o.driver.is_none() && o.depart_at > now {
                return !o.trip().is_some_and(|t| t.is_parking);
            }
            seen.push(o.id);
            next = o.blocked_by;
        }
        false
    }

    /// The extra locks of a route over these segments (crossings.rs), with the index of the
    /// segment the train has to leave to release each.
    pub(super) fn path_locks(&self, path: &[SegId]) -> Vec<(Lock, usize)> {
        self.layout.crossings.locks(path, &|s| self.router.length(s), &|s, lo, hi| self.router.canonical_piece(s, lo, hi))
    }

    /// The extra locks of the block from s_a to s_b of the train's route, each with the
    /// route distance its tail has to pass to release it (the end of the segment that needs
    /// it). Only the part from a route signal on is a route of the game (a train set down
    /// on the track has none; one at a platform stops a few metres before its signal).
    pub(super) fn block_locks(&self, train: &Train, s_b: f64, s_end: f64) -> Vec<(Lock, f64)> {
        let signals = self.signals_along(train, s_b - 1.0, s_end - 0.5);
        let Some(first) = signals.iter().filter(|x| x.2 && !self.map.signals[x.1].routes.is_empty()).map(|x| x.0).reduce(f64::min) else {
            return vec![];
        };
        let (s_a, s_b) = (first.max(s_b - 1.0), s_end);
        let mut s = -train.front.1;
        let (mut path, mut ends) = (Vec::new(), Vec::new());
        for &seg in &train.route {
            let length = self.router.length(seg);
            if s + length > s_a + 1e-6 && s < s_b - 1e-6 {
                path.push(seg);
                ends.push((s + length).min(s_b));
            }
            s += length;
            if s >= s_b {
                break;
            }
        }
        self.path_locks(&path).into_iter().map(|(lock, i)| (lock, ends[i])).collect()
    }

    /// All that the routes set with the block from s_from to s_to lock: the whole routes, also
    /// where they go on behind the block (to the signal after a stop). The game sets a route
    /// only when all of it can be locked (RouteSection.canSetRoute).
    fn whole_routes(&self, train: &Train, s_from: f64, s_to: f64) -> (Vec<Piece>, Vec<Lock>) {
        let (mut track, mut locks) = (Vec::new(), Vec::new());
        for (s_sig, sig) in self.block_route_signals(train, s_from, s_to) {
            let mut s = -train.front.1;
            let at = train.route.iter().position(|&seg| {
                let here = self.map.signals[sig].segment == Some(seg) && (s + self.map.signals[sig].distance - s_sig).abs() < 0.01;
                s += self.router.length(seg);
                here
            });
            let Some((index, _)) = at.and_then(|i| self.match_route(sig, &train.route[i..], Self::shunts_to(train, s_sig))) else { continue };
            track.extend(self.route_pieces(sig, index));
            locks.extend(self.path_locks(&self.map.signals[sig].routes[index - 1].segments).into_iter().map(|l| l.0));
        }
        (track, locks)
    }

    /// All trains' locks: their reserved track and the extra locks, and all that their routes'
    /// parts keep until the whole train has left them and the release time is over
    /// (RouteSection.onTrainHasLeftSubsection).
    pub(super) fn all_locks(&self) -> HashMap<SegId, Vec<(f64, f64, u16, bool)>> {
        let mut all: HashMap<SegId, Vec<(f64, f64, u16, bool)>> = HashMap::new();
        for t in self.trains.values() {
            for &(seg, lo, hi, _) in &t.reserved {
                all.entry(seg).or_default().push((lo, hi, t.id, false));
            }
            for &(((seg, lo, hi), protection), _) in &t.locks {
                all.entry(seg).or_default().push((lo, hi, t.id, protection));
            }
        }
        let held = self.trains.values().flat_map(|t| t.held.iter().map(move |h| (t.id, h)));
        for (id, h) in held.chain(self.gone.iter().map(|h| (GONE, h))).filter(|(_, h)| self.still_held(h)) {
            for (&(seg, lo, hi), protection) in h.pieces.iter().map(|p| (p, false)).chain(h.locks.iter().map(|l| (&l.0, l.1))) {
                all.entry(seg).or_default().push((lo, hi, id, protection));
            }
        }
        all
    }

    /// Another train whose locks conflict with these (ControlCenter.canLockRoute: two
    /// protection locks do not).
    pub(super) fn lock_conflict(&self, own: u16, track: &[Piece], extra: &[Lock]) -> Option<u16> {
        let ours = track.iter().map(|p| (p, false)).chain(extra.iter().map(|l| (&l.0, l.1)));
        for (&(seg, lo, hi), protection) in ours {
            for &(olo, ohi, id, oprot) in self.locks.get(&seg).into_iter().flatten() {
                if id != own && !(protection && oprot) && lo < ohi - 0.01 && olo < hi - 0.01 {
                    return Some(id);
                }
            }
        }
        None
    }

    /// The parts in which the game releases a route behind the train
    /// (RouteSection.initialize): up to each main signal on the way and each one of the
    /// other direction where routes start, if at least 15 m apart.
    pub(super) fn hold_route(&self, train: &mut Train, sig: usize, index: usize, odo: f64) {
        let signal = &self.map.signals[sig];
        let route = &signal.routes[index - 1];
        let Some(end) = route.target_distance else { return };
        let mut cuts = Vec::new();
        let last = route.segments.len().saturating_sub(1);
        // metres from the signal to the start of the segment
        let mut s = -signal.distance;
        let on = |seg: SegId| self.map.signals_by_segment.get(&seg).into_iter().flatten().map(|&i| &self.map.signals[i]);
        let total = route.segments[..last].iter().map(|&x| self.router.length(x)).sum::<f64>() - signal.distance + end;
        for &seg in &route.segments {
            let length = self.router.length(seg);
            cuts.extend(on(seg).filter(|x| x.main).map(|x| (s + x.distance, false)));
            if let Some(back) = self.router.reverse(seg) {
                cuts.extend(on(back).filter(|x| x.main && x.terminates_route && !x.routes.is_empty()).map(|x| (s + length - x.distance, true)));
            }
            s += length;
        }
        cuts.retain(|c: &(f64, bool)| c.0 > 0.01 && c.0 < total - 0.01);
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        // no part under 15 m; a signal of the other direction then takes the place of those before
        let length = |n: usize| cuts[n].0 - if n > 0 { cuts[n - 1].0 } else { 0.0 };
        let mut keep: Vec<bool> = (0..cuts.len()).map(|n| length(n) >= 15.0).collect();
        for n in (0..cuts.len()).filter(|&n| cuts[n].1 && length(n) < 15.0) {
            let mut sum = length(n);
            for k in (0..n).rev() {
                sum += length(k);
                keep[k] = false;
                if sum > 15.0 {
                    break;
                }
            }
            keep[n] = sum > 10.0;
        }
        let ends = cuts.iter().zip(keep).filter(|c| c.1).map(|c| c.0 .0).chain([total]);
        let mut from = 0.0;
        for to in ends {
            let (mut s, mut pieces) = (-signal.distance, Vec::new());
            for &seg in &route.segments {
                let length = self.router.length(seg);
                let (lo, hi) = ((from - s).max(0.0), (to - s).min(length));
                if hi > lo {
                    pieces.push(self.router.canonical_piece(seg, lo, hi));
                }
                s += length;
            }
            let path: Vec<SegId> = {
                let mut s = -signal.distance;
                let mut v = Vec::new();
                for &seg in &route.segments {
                    let length = self.router.length(seg);
                    if s + length > from && s < to {
                        v.push(seg);
                    }
                    s += length;
                }
                v
            };
            let locks = self.path_locks(&path).into_iter().map(|l| l.0).collect();
            train.held.push(Held { pieces, locks, signal_odo: odo, end_odo: odo + to, release: self.layout.release_times[sig], left_at: None, turned: false });
            from = to;
        }
    }

    pub(super) fn still_held(&self, held: &Held) -> bool {
        held.left_at.is_none_or(|t| self.clock.minutes < t + held.release)
    }

    /// Does the game still keep some of these pieces locked behind another train? Not asked
    /// for the train's own route (`own`): the game sets it only once that is released.
    pub(super) fn held_by_others(&self, pieces: &[Piece], own_id: u16, own: &[Piece]) -> bool {
        let others = self.trains.values().filter(|t| t.id != own_id);
        others.flat_map(|t| &t.held).chain(&self.gone).filter(|h| self.still_held(h)).flat_map(|h| h.pieces.iter().chain(h.locks.iter().map(|l| &l.0))).any(|&(seg, lo, hi)| {
            pieces.iter().filter(|p| p.0 == seg).any(|&(_, a, b)| {
                let (from, to) = (lo.max(a), hi.min(b));
                to - from > 0.01 && !own.iter().any(|o| o.0 == seg && o.1 <= from + 0.01 && to <= o.2 + 0.01)
            })
        })
    }

    /// The track of a signal's route, from the signal to its target.
    pub(super) fn route_pieces(&self, sig: usize, index: usize) -> Vec<Piece> {
        let signal = &self.map.signals[sig];
        let route = &signal.routes[index - 1];
        let last = route.segments.len().saturating_sub(1);
        let mut pieces = Vec::new();
        for (i, &seg) in route.segments.iter().enumerate() {
            let lo = if i == 0 { signal.distance } else { 0.0 };
            let hi = route.target_distance.filter(|_| i == last).unwrap_or(self.router.length(seg));
            if hi > lo {
                pieces.push(self.router.canonical_piece(seg, lo, hi));
            }
        }
        pieces
    }

    // -- when a route may be set (clearance.rs) ------------------------------------------

    /// Route signals whose routes a block from s_from to s_to sets (as set_routes) and
    /// that are not set yet: (route distance, signal).
    pub(super) fn block_route_signals(&self, train: &Train, s_from: f64, s_to: f64) -> Vec<(f64, usize)> {
        let mut out = Vec::new();
        let mut s = -train.front.1;
        for &seg in &train.route {
            if s > s_to {
                break;
            }
            for &(d, sig) in self.layout.route_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                let sd = s + d;
                let id = &self.map.signals[sig].id;
                let set = train.signal_routes.iter().any(|e| &e.signal == id && (e.odo - train.odo - sd).abs() < 1.0);
                if (s_from - 1.0).max(-0.5) <= sd && sd < s_to - 0.5 && !set {
                    out.push((sd, sig));
                }
            }
            s += self.router.length(seg);
        }
        out
    }

    /// Signals and markers along the train's route between route distances a and b, in
    /// order: (distance, signal, passed in its own direction). Markers count both ways.
    pub(super) fn signals_along(&self, train: &Train, a: f64, b: f64) -> Vec<(f64, usize, bool)> {
        let mut out = Vec::new();
        let mut s = -train.front.1;
        for &seg in &train.route {
            if s > b {
                break;
            }
            let length = self.router.length(seg);
            for &i in self.map.signals_by_segment.get(&seg).into_iter().flatten() {
                let d = s + self.map.signals[i].distance;
                if a <= d && d <= b {
                    out.push((d, i, true));
                }
            }
            if let Some(back) = self.router.reverse(seg) {
                for &i in self.map.signals_by_segment.get(&back).into_iter().flatten() {
                    let x = &self.map.signals[i];
                    let d = s + length - x.distance;
                    if clearance::is_marker(x.cls.as_deref()) && a <= d && d <= b {
                        out.push((d, i, false));
                    }
                }
            }
            s += length;
        }
        out.sort_by(|x, y| x.0.total_cmp(&y.0));
        out
    }

    /// Route signals between route distances a and b, set or not.
    pub(super) fn route_signals_between(&self, train: &Train, a: f64, b: f64) -> usize {
        self.signals_along(train, a, b).iter().filter(|x| x.2 && !self.map.signals[x.1].routes.is_empty()).count()
    }

    /// A main signal a route section may end at (_createRouteFromPath: canTerminateRoute).
    pub(super) fn ends_section(&self, sig: usize) -> bool {
        let s = &self.map.signals[sig];
        s.main && s.terminates_route
    }

    /// Does a route section of the train end at the signal at route distance s? At one for shunting
    /// only where the train shunts to the stop before it, others run past it (`match_route`).
    pub(super) fn ends_section_of(&self, train: &Train, s: f64, sig: usize) -> bool {
        let shunts_there = || {
            let stop = self.stop_before(train, s).filter(|&(_, at)| self.route_signals_between(train, at + 0.5, s - 0.5) == 0);
            stop.is_some_and(|(key, _)| train.chain[key.trip].on_sight(key.real))
        };
        self.ends_section(sig) && (!self.map.signals[sig].shunting_sign || shunts_there())
    }

    /// The ends of the route sections from route distance s on, at most `n`.
    pub(super) fn section_ends(&self, train: &Train, s: f64, n: usize) -> Vec<f64> {
        let end = self.route_length(train);
        let mut ends: Vec<f64> =
            self.signals_along(train, s + 0.5, end).into_iter().filter(|x| x.2 && self.ends_section_of(train, x.0, x.1)).map(|x| x.0).take(n).collect();
        if ends.len() < n {
            ends.push(end);
        }
        ends
    }

    /// The last stop the train makes before route distance s, with its route distance (0: it
    /// stands there).
    pub(super) fn stop_before(&self, train: &Train, s: f64) -> Option<(StopKey, f64)> {
        let stands = train.state == State::Dwell;
        let stop = train.stop_points().iter().enumerate().filter(|(i, p)| p.s < s - 0.5 || (*i == 0 && stands)).last().map(|(_, p)| (p.key, p.s));
        stop.or(train.exit().map(|e| (e.stop, 0.0)))
    }

    /// Minutes until the train reaches route distance s, as the game reckons it
    /// (RouteSection.getETA: 12 m/s, and it leaves the platform sections on the way no earlier
    /// than at their departure). A train standing at the signal, or at a stop with no other
    /// main signal before it, has 0, as there what is left of its section counts.
    pub(super) fn eta(&self, train: &Train, s: f64) -> f64 {
        let at_signal = s <= SIGNAL_MARGIN + 1.0
            || (train.state == State::Dwell && !self.signals_along(train, 0.0, s - 0.5).iter().any(|x| x.2));
        let minutes = |a: f64, b: f64| if at_signal { 0.0 } else { (b - a) / clearance::ETA_SPEED / 60.0 };
        // a stop it only passes counts as well: its route section has the departure time
        let mut stops: Vec<(f64, f64)> = train.vias.iter().map(|v| (v.1 - train.odo, train.stop_departure(v.0))).filter(|v| v.0 > 0.0 && v.0 < s - 0.5).collect();
        stops.extend(train.exit().map(|e| (0.0, e.departure)));
        let stands = train.state == State::Dwell;
        for (i, p) in train.stop_points().iter().enumerate() {
            if p.s < s - 0.5 || (i == 0 && stands) {
                stops.push((p.s, if i == 0 && stands { train.exit_departure(p.key).unwrap_or(train.depart_at) } else { train.section_departure(p.key) }));
            }
        }
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(first) = stops.first() else { return minutes(0.0, s) };
        let ends: Vec<f64> =
            self.signals_along(train, first.0, s - 0.5).into_iter().filter(|x| x.2 && self.ends_section_of(train, x.0, x.1)).map(|x| x.0).collect();
        let (mut eta, mut from) = (0.0f64, 0.0);
        for (i, &(at, departure)) in stops.iter().enumerate() {
            // the platform's section ends at the next signal behind the stop
            let end = if i + 1 == stops.len() && ends.iter().all(|&e| e <= at) { s } else { ends.iter().copied().find(|&e| e > at).unwrap_or(s) };
            eta = (eta + minutes(from, end)).max(departure - self.clock.minutes);
            from = end;
        }
        eta + minutes(from, s)
    }

    /// The departure from the last stop before route distance s.
    pub(super) fn departure_before(&self, train: &Train, s: f64) -> Option<f64> {
        // a stop it only passes counts as well: its route section has the departure time
        let passed = train.vias.iter().filter(|v| v.1 - train.odo < s - 0.5 && v.1 > train.odo).map(|v| train.stop_departure(v.0));
        let stop = self.stop_before(train, s).map(|(key, at)| {
            if let Some(exit) = train.exit().filter(|e| e.stop == key) {
                exit.departure
            } else if train.state == State::Dwell && at == 0.0 && key == train.stop_key() {
                train.exit_departure(key).unwrap_or(train.depart_at)
            } else {
                train.section_departure(key)
            }
        });
        passed.chain(stop).reduce(f64::max)
    }

    pub(super) fn is_free(&self, train: &Train, pieces: &[Piece], occupancy: &Occupancy) -> bool {
        !taken(pieces, occupancy, train.id) && !self.held_by_others(pieces, train.id, &[])
    }

    /// The position at route distance s.
    pub(super) fn pos_at(&self, train: &Train, s: f64) -> Option<Pos> {
        let mut at = -train.front.1;
        for &seg in &train.route {
            let length = self.router.length(seg);
            if s <= at + length + 1e-6 {
                return Some((seg, (s - at).max(0.0)));
            }
            at += length;
        }
        None
    }

    /// The pieces of a way of `length` metres from `from` over `segments`.
    pub(super) fn way_pieces(&self, from: Pos, length: f64, segments: &[SegId]) -> Vec<Piece> {
        let mut left = length;
        let mut out = Vec::new();
        for (k, &seg) in segments.iter().enumerate() {
            let lo = if k == 0 { from.1 } else { 0.0 };
            let hi = self.router.length(seg).min(lo + left);
            left -= hi - lo;
            if hi > lo {
                out.push(self.router.canonical_piece(seg, lo, hi));
            }
        }
        out
    }

    pub(super) fn pieces_between(&self, train: &Train, a: f64, b: f64) -> Vec<Piece> {
        self.pieces_along(train, a, b).into_iter().map(|(s, lo, hi, _)| (s, lo, hi)).collect()
    }

    /// The positions of a signal or marker; a marker both ways.
    pub(super) fn positions_of(&self, name: &str) -> Vec<Pos> {
        let Some(&i) = self.layout.signal_names.get(name) else { return vec![] };
        let s = &self.map.signals[i];
        let Some(seg) = s.segment else { return vec![] };
        let mut out = vec![(seg, s.distance)];
        if clearance::is_marker(s.cls.as_deref()) || s.routes.is_empty() {
            if let Some(back) = self.router.reverse(seg) {
                out.push((back, self.router.length(seg) - s.distance));
            }
        }
        out
    }

    /// Set the route out of the station before departure: plan the path to the next stops,
    /// if that was not done on the way here, and extend the authority along it (the train
    /// stays until its departure).
    pub(super) fn preclear(&mut self, train: &mut Train, occupancy: &mut Occupancy) {
        self.plan_ahead(train);
        train.take_next();
        if !train.has_way_on() {
            train.preclear_at = None; // not possible: routes at departure
            return;
        }
        self.extend_authority(train, occupancy);
    }

    /// Extend the movement authority block by block as far as the game would set routes.
    /// False: the next block is not given now.
    pub(super) fn extend_authority(&mut self, train: &mut Train, occupancy: &mut Occupancy) -> bool {
        if train.exit_behind.is_some() {
            // there is no route to set from that signal, so the switches behind it would stay as they are
            train.blocked_by = None;
            train.waiting_for = Some(PAST_EXIT);
            return false;
        }
        for _ in 0..8 {
            if !self.request_authority(train, occupancy) {
                if train.state == State::Running && train.target.is_some_and(|t| train.eoa - train.odo >= t - 0.5) {
                    train.blocked_by = None; // only the way on from its next stop waits
                    return true;
                }
                return train.blocked_by.is_none() && train.waiting_for.is_none();
            }
            if train.eoa >= train.odo + self.route_length(train) - 0.5 {
                break;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use super::super::testing::{berlin, city};

    /// ControlCenterTrip.allowsClearanceForSection: routes are set at most 4 minutes ahead (or what
    /// the stop says), those of self-block signals however far, also behind the next stops.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn self_block_signals_do_not_wait_for_the_eta() {
        for name in ["Berlin", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(mut tr) = city(name, 7.0 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            let mut seen: HashSet<(u16, String, i64)> = HashSet::new();
            let (mut early, mut others) = (0, 0);
            for step in 0..(10 * 60 * 2) {
                tr.clock.advance(0.5);
                tr.update(0.5);
                for t in tr.trains.values() {
                    let next = tr.signals_along(t, (t.eoa - t.odo - 0.5).max(0.0), f64::MAX).into_iter().find(|x| x.2 && !tr.map.signals[x.1].routes.is_empty());
                    assert!(t.waiting_for != Some("ETA") || next.is_none_or(|x| !tr.map.signals[x.1].auto_block), "{name}: train {} waits for the ETA", t.id);
                    for e in &t.signal_routes {
                        if !seen.insert((t.id, e.signal.clone(), e.odo.round() as i64)) || step < 120 || e.odo <= t.odo {
                            continue;
                        }
                        let sig = tr.map.signal_index[&e.signal];
                        let eta = tr.eta(t, e.odo - t.odo);
                        if tr.map.signals[sig].auto_block {
                            early += (eta > clearance::ROUTE_SETTING_MAX_ETA && tr.stop_before(t, e.odo - t.odo).is_some()) as i32;
                        } else {
                            let max = t.stop_points().iter().filter_map(|p| t.stop_at(p.key).route_setting_max_eta).fold(clearance::ROUTE_SETTING_MAX_ETA, f64::max);
                            assert!(eta <= max + 0.1, "{name}: train {} {}: route set {eta:.1} min ahead", t.id, e.signal);
                            others += 1;
                        }
                    }
                }
            }
            // Gesamt: another signal with the limit comes before them each time
            assert!((early > 0 || name != "Berlin") && others > 100, "{name}: {early} {others}");
        }
    }

    /// A train at a stop reaches the exit signal at its departure and those behind it later, by the
    /// length of the sections between (RouteSection.getETA), also with only one stop before them.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn eta_counts_the_way_behind_the_exit_signal() {
        let Some(mut tr) = city("Hamburg", 12.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let mut seen = 0;
        for _ in 0..(10 * 60) {
            tr.clock.advance(1.0);
            tr.update(1.0);
            let now = tr.clock.minutes;
            // until shortly before the departure: then the way to the exit signal is longer than the wait
            for t in tr.trains.values().filter(|t| t.state == State::Dwell && t.vias.is_empty() && t.depart_at > now + 0.5) {
                let ends = tr.section_ends(t, 0.0, 2);
                let next_stop = t.stop_points().get(1).map_or(0.0, |p| p.s);
                if ends.len() < 2 || ends[1] >= next_stop || ends[0] > 300.0 {
                    continue;
                }
                let etas = [tr.eta(t, ends[0]), tr.eta(t, ends[1])];
                let way = (ends[1] - ends[0]) / clearance::ETA_SPEED / 60.0;
                assert!((etas[1] - etas[0] - way).abs() < 0.01, "{}: {etas:?}, {ends:?}", t.describe());
                seen += 1;
            }
        }
        assert!(seen > 100, "{seen}");
    }

    /// The track of a route's part is free once the train has left that part, although the
    /// tail still stands in the same segment (a train parked just clear of a switch).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn track_is_freed_in_the_parts_of_the_route() {
        let Some(mut tr) = city("Hamburg", 22.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let mut freed = 0;
        for _ in 0..(15 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for t in tr.trains.values() {
                for h in t.held.iter().filter(|h| !h.turned && h.left_at.is_some()) {
                    for &(seg, lo, hi, end) in &t.reserved {
                        assert!(hi - lo <= end - h.end_odo + 0.01, "train {}: segment {seg} still reserved behind it", t.id);
                        freed += (hi - lo < tr.router.length(seg) - 0.01 && (hi - lo - (end - h.end_odo)).abs() < 0.01) as usize;
                    }
                }
            }
        }
        assert!(freed > 0, "no train left a part inside a segment");
    }

    /// Trains behind one that waits for its departure time are not stuck.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn waiting_for_a_train_ahead_of_its_time_is_not_stuck() {
        let Some(mut tr) = city("Hamburg", 12.0 * 60.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        for _ in 0..240 {
            tr.clock.advance(0.5);
            tr.update(0.5);
        }
        let now = tr.clock.minutes;
        let mut ids: Vec<u16> = tr.trains.keys().copied().collect();
        ids.sort();
        let (first, second, third) = (ids[0], ids[1], ids[2]);
        let set = |tr: &mut Traffic, id: u16, state: State, depart: f64, by: Option<u16>| {
            let t = tr.trains.get_mut(&id).unwrap();
            (t.state, t.depart_at, t.blocked_by) = (state, depart, by);
        };
        set(&mut tr, first, State::Dwell, now + 40.0, None);
        set(&mut tr, second, State::Running, now, Some(first));
        set(&mut tr, third, State::Running, now, Some(second));
        let waits = |tr: &Traffic, id: u16| tr.waits_for_timetable(&tr.trains[&id], now);
        assert!(waits(&tr, second) && waits(&tr, third), "behind it, and in the queue");
        set(&mut tr, first, State::Dwell, now - 1.0, None);
        assert!(!waits(&tr, second), "its time has come");
        set(&mut tr, first, State::Running, now, Some(third));
        assert!(!waits(&tr, second) && !waits(&tr, third), "they block each other");

        let parked = tr.data.timetables.values().find(|t| t.is_parking).unwrap().clone();
        set(&mut tr, first, State::Dwell, now + 300.0, None);
        let t = tr.trains.get_mut(&first).unwrap();
        (t.chain, t.trip_index) = (vec![parked], 0);
        assert!(!waits(&tr, second), "parked for the night");
    }

    /// A route stays locked in parts, each until the whole train has left it and 1-5 s more.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn routes_stay_locked_behind_the_train() {
        let Some(mut tr) = berlin(20.0 * 60.0 + 27.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let release = |name: &str| {
            let i = tr.map.signals.iter().position(|s| s.name.as_deref() == Some(name)).unwrap();
            (tr.layout.release_times[i] * 60.0).round()
        };
        assert_eq!((release("Go#D2"), release("U#K5")), (4.0, 2.0), "SpDrS, ESTW");

        // (train, end of the part) -> when the train had left it
        let mut left: HashMap<(u16, i64), f64> = HashMap::new();
        let (mut released, mut split) = (0, 0);
        for _ in 0..(5 * 60 * 5) {
            tr.clock.advance(0.2);
            tr.update(0.2);
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                let tail = t.odo - t.length + END_TO_BOGIE;
                split += t.held.iter().filter(|h| t.held.iter().filter(|o| o.signal_odo == h.signal_odo).count() > 1).count();
                for h in t.held.iter().filter(|h| !h.turned && tr.still_held(h)) {
                    let mine = tr.held_by_others(&h.pieces, t.id, &[]);
                    let theirs = tr.held_by_others(&h.pieces, 0, &[]);
                    assert!(theirs, "locked for the others");
                    assert!(mine || !tr.held_by_others(&h.pieces, 0, &h.pieces), "a train's own route doesn't count");
                    if h.end_odo <= tail {
                        let since = *left.entry((t.id, h.end_odo.round() as i64)).or_insert(now);
                        assert!((now - since) * 60.0 < h.release * 60.0 + 0.5, "train {} keeps a part too long", t.id);
                        released += 1;
                    } else {
                        assert!(h.left_at.is_none(), "train {} still in the part", t.id);
                    }
                }
            }
        }
        assert!(released > 100 && split > 0, "{released} {split}");
    }

    /// A train that changed ends keeps its way into the platform locked until it has left it.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn routes_stay_locked_under_a_turned_train() {
        let Some(mut tr) = berlin(6.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let (mut standing, mut released) = (0, 0);
        let mut before: HashSet<u16> = HashSet::new();
        for _ in 0..(25 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            let mut locked = HashSet::new();
            for t in tr.trains.values().filter(|t| t.held.iter().any(|h| h.turned)) {
                let on = tr.stands_on(t);
                let under = |h: &Held| h.pieces.iter().any(|p| on.iter().any(|o| o.0 == p.0 && o.1.max(p.1) < o.2.min(p.2) - 0.01));
                let mut turned = t.held.iter().filter(|h| h.turned).peekable();
                while turned.peek().is_some_and(|h| h.left_at.is_some()) {
                    turned.next();
                }
                if let Some(h) = turned.next() {
                    assert!(under(h), "train {} has left the part", t.id);
                    assert!(tr.held_by_others(&h.pieces, 0, &[]) && !tr.held_by_others(&h.pieces, t.id, &[]), "locked for the others only");
                    locked.insert(t.id);
                    standing += 1;
                }
            }
            released += before.iter().filter(|id| tr.trains.contains_key(id) && !locked.contains(id)).count();
            before = locked;
        }
        assert!(standing > 0 && released > 0, "{standing} {released}");
    }

    /// No two routes lock the same crossing, flank or crossing switch at once, unless both
    /// only as protection.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn routes_lock_crossings_and_flanks() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        assert!(tr.layout.crossings.counts().0 > 0 && tr.layout.crossings.counts().1 > 0, "{:?}", tr.layout.crossings.counts());
        let (mut checked, mut extra) = (0, 0);
        for _ in 0..(10 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for (seg, list) in tr.all_locks() {
                for (i, a) in list.iter().enumerate() {
                    for b in &list[i + 1..] {
                        let overlap = a.0 < b.1 - 0.01 && b.0 < a.1 - 0.01;
                        assert!(a.2 == b.2 || !overlap || (a.3 && b.3), "trains {} and {} both lock {seg}: {a:?} {b:?}", a.2, b.2);
                        checked += 1;
                    }
                }
            }
            extra += tr.trains.values().map(|t| t.locks.len()).sum::<usize>();
        }
        assert!(checked > 0 && extra > 0, "{checked} {extra}");
        assert!(tr.stats.route_waits.contains_key("flank or crossing locked"), "{:?}", tr.stats.route_waits);
    }

    /// A removed train's routes stay locked for their release time, as the game frees a
    /// destroyed route only then.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn removed_trains_keep_their_locks_for_the_release_time() {
        let Some(mut tr) = berlin(20.0 * 60.0 + 30.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut checked = 0;
        for _ in 0..(20 * 60 * 2) {
            let before = tr.gone.len();
            tr.clock.advance(0.5);
            tr.update(0.5);
            if tr.gone.len() > before {
                let h = tr.gone.last().unwrap();
                let (pieces, release, left) = (h.pieces.clone(), h.release, h.left_at.unwrap());
                assert!(release > 0.0 && !pieces.is_empty());
                assert!(tr.held_by_others(&pieces, 0, &[]), "locked right after the removal");
                assert!(tr.all_locks().values().flatten().any(|l| l.2 == GONE));
                while tr.clock.minutes < left + release + 1.0 / 60.0 {
                    tr.clock.advance(0.5);
                    tr.update(0.5);
                }
                assert!(!tr.gone.iter().any(|g| g.left_at == Some(left) && g.pieces == pieces), "freed after the release time");
                checked += 1;
                if checked == 3 {
                    break;
                }
            }
        }
        assert!(checked > 0, "no train removed");
    }
}
