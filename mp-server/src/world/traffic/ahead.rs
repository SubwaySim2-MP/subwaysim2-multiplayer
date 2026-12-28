//! What lies on a train's route and how far ahead: track, signals, the ends of the route
//! sections, stops, and when the train gets there. Route distances count from its front.

use super::train::{State, StopKey, Train};
use super::{Traffic, SIGNAL_MARGIN};
use crate::mapdata::SegId;
use crate::world::clearance;
use crate::world::routing::{Piece, Pos};

impl Traffic {
    /// The position at route distance s.
    pub(super) fn pos_at(&self, train: &Train, s: f64) -> Option<Pos> {
        for (seg, at, length) in self.router.along(train.front.1, &train.route) {
            if s <= at + length + 1e-6 {
                return Some((seg, (s - at).max(0.0)));
            }
        }
        None
    }

    pub(super) fn route_length(&self, train: &Train) -> f64 {
        train.route.iter().map(|&s| self.router.length(s)).sum::<f64>() - train.front.1
    }

    /// Physical pieces of the route between route distances s_from and s_to, with the
    /// odometer value where the front leaves each piece.
    pub(super) fn pieces_along(&self, train: &Train, s_from: f64, s_to: f64) -> Vec<(SegId, f64, f64, f64)> {
        let mut out = Vec::new();
        for (seg, s, length) in self.router.along(train.front.1, &train.route) {
            if s >= s_to {
                break;
            }
            let (a, b) = (s_from.max(s), s_to.min(s + length));
            if b > a + 1e-6 {
                let (lo, hi) = (a - s, b - s);
                let (cseg, clo) = self.router.canonical(seg, lo);
                let (_, chi) = self.router.canonical(seg, hi);
                out.push((cseg, clo.min(chi), clo.max(chi), train.odo + b));
            }
        }
        out
    }

    pub(super) fn pieces_between(&self, train: &Train, a: f64, b: f64) -> Vec<Piece> {
        self.pieces_along(train, a, b).into_iter().map(|(s, lo, hi, _)| (s, lo, hi)).collect()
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

    /// Signals and markers along the train's route between route distances a and b, in
    /// order: (distance, signal, passed in its own direction). Markers count both ways.
    pub(super) fn signals_along(&self, train: &Train, a: f64, b: f64) -> Vec<(f64, usize, bool)> {
        let mut out = Vec::new();
        for (seg, s, length) in self.router.along(train.front.1, &train.route) {
            if s > b {
                break;
            }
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
        }
        out.sort_by(|x, y| x.0.total_cmp(&y.0));
        out
    }

    /// Route signals between route distances a and b, set or not.
    pub(super) fn route_signals_between(&self, train: &Train, a: f64, b: f64) -> usize {
        self.signals_along(train, a, b).iter().filter(|x| x.2 && !self.map.signals[x.1].routes.is_empty()).count()
    }

    /// Route signals whose routes a block from s_from to s_to sets (as set_routes) and
    /// that are not set yet: (route distance, signal).
    pub(super) fn block_route_signals(&self, train: &Train, s_from: f64, s_to: f64) -> Vec<(f64, usize)> {
        let mut out = Vec::new();
        for (seg, s, _) in self.router.along(train.front.1, &train.route) {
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
        }
        out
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
}

#[cfg(test)]
mod tests {
    use super::super::testing::city;
    use super::*;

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
}
