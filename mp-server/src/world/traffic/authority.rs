//! Which track trains stand on and have reserved, and how far each may move (the end of its
//! authority).

use std::collections::HashMap;

use super::train::{State, Train};
use super::{JAM_LIMIT, STUCK_LIMIT, Traffic, END_TO_BOGIE, PAST_EXIT, SIGNAL_MARGIN};
use crate::mapdata::SegId;
use crate::world::crossings::Lock;
use crate::world::routing::Piece;
use crate::world::selfblock::Occupancy;

const ON_SIGHT_GAP: f64 = 10.0; // m a train on sight stops behind the one on its track (own value: the game has none)
const SIGNAL_AT_STOP: f64 = 20.0; // m: a signal this close before a stop point belongs to the stop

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
    /// The track under the train.
    pub(super) fn stands_on(&self, train: &Train) -> Vec<Piece> {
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

    /// Route distance of the next block boundary after s_from: a main signal, a stop point
    /// or the end of the route. Returns (distance, is_signal).
    pub(super) fn next_boundary(&self, train: &Train, s_from: f64) -> (f64, bool) {
        let end = train.stop_points().last().map_or_else(|| self.route_length(train), |p| p.s);
        let limit = train.stop_after(s_from + 0.5).unwrap_or(end);
        for (seg, s, _) in self.router.along(train.front.1, &train.route) {
            if s > limit {
                break;
            }
            for &(d, _) in self.layout.route_signals.get(&seg).map(|v| v.as_slice()).unwrap_or(&[]) {
                let sd = s + d;
                if sd > s_from + SIGNAL_MARGIN + 1.0 && sd <= limit - SIGNAL_AT_STOP {
                    return (sd, true);
                }
            }
        }
        (limit, false)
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
        // up to the unit it couples there, on sight
        let unit = self.unit_ahead(train, s_end).filter(|u| !is_signal && u.1 > s_eoa.max(0.0));
        if let Some((_, point)) = unit {
            Self::move_last_stop(train, point - s_end);
            s_end = point;
        }
        let mut pieces = self.pieces_along(train, s_eoa.max(0.0), s_end);
        let bare = |pieces: &[(SegId, f64, f64, f64)]| -> Vec<Piece> { pieces.iter().map(|&(s, lo, hi, _)| (s, lo, hi)).collect() };
        let mut plain = bare(&pieces);
        let mut blocker = conflicts(&plain, occupancy, Some(train.id));
        train.blocked_by = blocker;
        if blocker.is_none() && unit.is_some() {
            blocker = unit.map(|u| u.0);
        } else if blocker.is_some() {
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
        for (seg, s, length) in self.router.along(train.front.1, &train.route) {
            if s >= s_to {
                break;
            }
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
        }
        // the signals of these routes have to be before its end
        let last = self.block_route_signals(train, s_from, s_to).last().map_or(s_from, |x| x.0.max(s_from));
        Some(body - ON_SIGHT_GAP).filter(|end| end.is_finite() && *end > last + 1.0)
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

    /// Has a train that should move stood too long (since minute `since`)? The first one of a jam
    /// sooner than those behind it, which get on once it is gone. The time counts from when it
    /// is the first: else one after the other would go.
    pub(super) fn is_stuck(&self, train: &mut Train, since: f64, now: f64) -> bool {
        if (now - since) * 60.0 > STUCK_LIMIT {
            return true;
        }
        if !self.leads_jam(train) {
            train.first_since = None;
            return false;
        }
        let first = *train.first_since.get_or_insert(now);
        (now - first.max(since)) * 60.0 > JAM_LIMIT
    }

    /// Is no other train in the way of this one? Of trains that block each other in a circle one
    /// leads: the others get on once it is gone.
    fn leads_jam(&self, train: &Train) -> bool {
        let mut seen = Vec::new();
        let mut next = train.blocked_by;
        while let Some(id) = next {
            if id == train.id {
                return seen.iter().all(|&other| train.id < other);
            }
            if seen.contains(&id) {
                return false; // the circle is further ahead
            }
            seen.push(id);
            next = match self.trains.get(&id) {
                Some(o) if o.blocked_by.is_some() => o.blocked_by,
                Some(_) => return false,
                None => return seen.len() == 1, // gone since
            };
        }
        true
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use super::super::testing::city;
    use crate::world::clearance;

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

    /// The first train of a jam goes after JAM_LIMIT, and the next one gets as long once it is the
    /// first: they don't all go at once. Behind others it is STUCK_LIMIT.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn the_first_train_of_a_jam_goes_first() {
        let Some(mut tr) = city("Berlin", 7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        for _ in 0..240 {
            tr.clock.advance(0.5);
            tr.update(0.5);
        }
        let ids: Vec<u16> = tr.trains.keys().copied().take(3).collect();
        let block = |tr: &mut Traffic, by: [Option<u16>; 3]| {
            for (id, by) in ids.iter().zip(by) {
                let t = tr.trains.get_mut(id).unwrap();
                (t.blocked_by, t.first_since) = (by, None);
            }
        };
        // the minute each of them is removed, all standing since minute 0
        let run = |tr: &mut Traffic, last: i32| {
            let mut gone = [None; 3];
            for now in 0..=last {
                for i in 0..3 {
                    let Some(mut t) = tr.trains.remove(&ids[i]) else { continue };
                    if tr.is_stuck(&mut t, 0.0, now as f64) {
                        gone[i] = Some(now);
                    }
                    if gone[i].is_none() {
                        tr.trains.insert(ids[i], t);
                    }
                }
            }
            gone
        };
        block(&mut tr, [None, Some(ids[0]), Some(ids[1])]);
        assert_eq!(run(&mut tr, 19), [Some(11), None, None], "those behind it have until minute 21");
        assert_eq!(run(&mut tr, 21), [None, Some(21), Some(21)]);
        // in a circle one goes, and the others are free
        let Some(mut tr) = city("Berlin", 7.0 * 60.0) else { return };
        for _ in 0..240 {
            tr.clock.advance(0.5);
            tr.update(0.5);
        }
        block(&mut tr, [Some(ids[2]), Some(ids[0]), Some(ids[1])]);
        assert_eq!(run(&mut tr, 19).iter().flatten().collect::<Vec<_>>(), [&11], "one of them");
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
}
