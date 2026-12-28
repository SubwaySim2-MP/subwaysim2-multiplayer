//! What the trains' routes lock (track, flanks, crossings) and how long: until the whole train
//! has left a part of the route and the release time is over.

use std::collections::HashMap;

use super::train::{Held, Train};
use super::Traffic;
use crate::mapdata::SegId;
use crate::world::crossings::Lock;
use crate::world::routing::Piece;
use crate::world::selfblock::{taken, Occupancy};

const GONE: u16 = u16::MAX; // the owner of locks of removed trains

impl Traffic {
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
        let (mut path, mut ends) = (Vec::new(), Vec::new());
        for (seg, s, length) in self.router.along(train.front.1, &train.route) {
            if s >= s_b {
                break;
            }
            if s + length > s_a + 1e-6 && s < s_b - 1e-6 {
                path.push(seg);
                ends.push((s + length).min(s_b));
            }
        }
        self.path_locks(&path).into_iter().map(|(lock, i)| (lock, ends[i])).collect()
    }

    /// All that the routes set with the block from s_from to s_to lock: the whole routes, also
    /// where they go on behind the block (to the signal after a stop). The game sets a route
    /// only when all of it can be locked (RouteSection.canSetRoute).
    pub(super) fn whole_routes(&self, train: &Train, s_from: f64, s_to: f64) -> (Vec<Piece>, Vec<Lock>) {
        let (mut track, mut locks) = (Vec::new(), Vec::new());
        for (s_sig, sig) in self.block_route_signals(train, s_from, s_to) {
            let signal = &self.map.signals[sig];
            let mut way = self.router.along(train.front.1, &train.route);
            let at = way.position(|(seg, s, _)| signal.segment == Some(seg) && (s + signal.distance - s_sig).abs() < 0.01);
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

    pub(super) fn is_free(&self, train: &Train, pieces: &[Piece], occupancy: &Occupancy) -> bool {
        !taken(pieces, occupancy, train.id) && !self.held_by_others(pieces, train.id, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use super::super::testing::berlin;
    use super::super::END_TO_BOGIE;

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
