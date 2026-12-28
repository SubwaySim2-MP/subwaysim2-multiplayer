//! The signals' routes for a train's way, and the aspects they show.

use std::collections::HashMap;

use rand::Rng;

use super::train::{RouteEntry, StopKey, Train};
use super::{Traffic, ROUTE_SET_MARGIN};
use crate::mapdata::{Route, SegId};
use crate::world::clearance;
use crate::world::selfblock::{taken, Occupancy};
use crate::world::signalspeed::{Choice, SignalSpeeds, MATCH_LOOKAHEAD_SECTIONS};

const FROM_LOOKBACK: usize = 4; // InterlockingManager.FROM_LOOKBACK_SECTIONS
const CHOOSE_BEFORE: f64 = 0.3; // s before a signal shows on the clients that its aspect is chosen (time for the message)

impl Traffic {
    // -- signals -------------------------------------------------------------------------

    /// 1-based index of the signal's route that fits the path `tail` (segments from the
    /// signal's segment on), or None; and whether the path ends before the route does.
    /// Shunting routes end at a signal that counts for shunting trains only (MainSignal.
    /// isRelevantForFilter), such as Hamburg's stop sign for trains that turn. Other trains run
    /// past it on the route to the next main signal, which clears the sign for them; as the
    /// target of their route it would stay at stop (RoutePathfinding, RouteSection.onRouteSet).
    /// `shunts_to`: metres to the stop of a train that is shunting; the route may end at such a
    /// signal behind it.
    pub(super) fn match_route(&self, sig: usize, tail: &[SegId], shunts_to: Option<f64>) -> Option<(usize, bool)> {
        let ends_there = |i: usize| shunts_to.is_some_and(|stop| stop <= self.length_of_route(sig, i + 1) + 0.5);
        self.best_route(sig, tail, |i, r| r.shunting && tail.starts_with(&r.segments) && ends_there(i))
            .or_else(|| self.best_route(sig, tail, |_, r| !r.shunting))
            .or_else(|| self.best_route(sig, tail, |_, _| true))
    }

    /// Metres from a signal to where its route (1-based) ends.
    fn length_of_route(&self, sig: usize, index: usize) -> f64 {
        self.route_pieces(sig, index).iter().map(|p| p.2 - p.1).sum()
    }

    /// Metres from route distance s to the stop the train goes to from there, if its routes to
    /// that stop are for shunting (ControlCenterTrip.getCurrentFilter).
    pub(super) fn shunts_to(train: &Train, s: f64) -> Option<f64> {
        let points = train.stop_points();
        let stop = points.iter().find(|p| p.s > s)?;
        train.chain[stop.key.trip].on_sight(stop.key.real).then_some(stop.s - s)
    }

    /// The route of a signal among those that `fits` allows that covers most of the path.
    fn best_route(&self, sig: usize, tail: &[SegId], fits: impl Fn(usize, &Route) -> bool) -> Option<(usize, bool)> {
        let mut best: Option<(usize, (usize, f64, isize), bool)> = None;
        for (i, route) in self.map.signals[sig].routes.iter().enumerate() {
            let segs = &route.segments;
            let n = segs.len().min(tail.len());
            if n == 0 || segs[..n] != tail[..n] || !fits(i, route) {
                continue;
            }
            let key = (n, -route.priority, -(i as isize));
            let better = match &best {
                None => true,
                Some((_, bk, _)) => {
                    (key.0, key.1, key.2).partial_cmp(&(bk.0, bk.1, bk.2)) == Some(std::cmp::Ordering::Greater)
                }
            };
            if better {
                best = Some((i + 1, key, n < segs.len()));
            }
        }
        best.map(|(i, _, partial)| (i, partial))
    }

    /// km/h: speedLimit of the stop the route of the signal at route distance s leads to, None
    /// for none. The game sets it on every route section of a trip towards that stop; the last
    /// one, at the platform, takes the next stop's if its own stop has none
    /// (ControlCenterTrip._createRouteSectionsTo).
    pub(super) fn timetable_limit(&self, train: &Train, s: f64) -> Option<f64> {
        let points = train.stop_points();
        let stop = points.iter().find(|p| p.s > s).or(points.last())?;
        let mut limit = train.stop_at(stop.key).speed_limit;
        if limit.is_none() && self.route_signals_between(train, s + 0.5, stop.s - 0.5) == 0 {
            limit = Self::key_after(train, stop.key).and_then(|key| train.stop_at(key).speed_limit);
        }
        limit.filter(|v| *v > 0.0 && *v < 999.0)
    }

    /// Is the route of the signal at route distance s on sight because of the stop it leads to
    /// (Timetable::on_sight)? A signal of an interlocking has its aspect from
    /// there (one for on sight, where the map wants that); one without an aspect for it would
    /// hold the train for good.
    pub(super) fn on_sight(&self, train: &Train, s: f64, sig: usize) -> bool {
        if self.layout.signal_speeds.in_interlocking(&self.map.signals[sig]) || SignalSpeeds::on_sight_limit(&self.map.signals[sig]).is_none() {
            return false;
        }
        let points = train.stop_points();
        train.on_sight_now
            || points.iter().find(|p| p.s > s).or(points.last()).is_some_and(|stop| train.chain[stop.key.trip].on_sight(stop.key.real))
    }

    /// The stop a train makes after another one, also of its next trip.
    pub(super) fn key_after(train: &Train, key: StopKey) -> Option<StopKey> {
        let trip = &train.chain[key.trip];
        if let Some(real) = (key.real + 1..trip.real.len()).find(|&i| !trip.passes(i)) {
            return Some(StopKey { trip: key.trip, real });
        }
        train.chain.get(key.trip + 1).filter(|t| !t.real.is_empty()).map(|_| StopKey { trip: key.trip + 1, real: 0 })
    }

    /// When the clients show a new route of this train: the game sets a train's routes one
    /// after the other where an interlocking runs (ControlCenter.getSetsRoutesSequentially;
    /// RouteSection.canSetNextSection waits for the previous route's onRouteSet), each
    /// taking the routing time. So a route counts from the train's previous one at the
    /// earliest; several routes given at once become visible one by one.
    pub(super) fn chained_clear_at(&self, train: &Train) -> f64 {
        let now = self.clock.minutes;
        let previous = train.signal_routes.iter().map(|e| e.clear_at).fold(now, f64::max);
        previous + self.layout.route_set_time / 60.0
    }

    /// When the clients show a route set now: where routes are set one after the other, after
    /// the route setting delay (0-1.5 s) and the signal's routing time; else as before.
    fn shown_at(&mut self, train: &mut Train, sig: usize) -> f64 {
        if !self.layout.clearance.sequential {
            return self.chained_clear_at(train);
        }
        let now = self.clock.minutes;
        let previous = train.signal_routes.iter().map(|e| e.clear_at).fold(now, f64::max);
        let delay = train.rng.gen_range(0.0..clearance::ROUTE_SETTING_DELAY_MAX);
        now.max(previous - ROUTE_SET_MARGIN / 60.0) + (delay + self.layout.clearance.routing_time[sig] + ROUTE_SET_MARGIN) / 60.0
    }

    /// Routes for the main signals the train may now pass: from the old end of authority
    /// (a signal there is passed now) to before the new one.
    pub(super) fn set_routes(&mut self, train: &mut Train, s_from: f64, s_to: f64) {
        self.physical_occupancy(train);
        let route = train.route.clone();
        let way: Vec<_> = self.router.along(train.front.1, &route).collect();
        for (i, (seg, s, _)) in way.into_iter().enumerate() {
            if s > s_to {
                break;
            }
            let sigs = self.layout.route_signals.get(&seg).cloned().unwrap_or_default();
            for (d, sig) in sigs {
                let sd = s + d;
                if !((s_from - 1.0).max(-0.5) <= sd && sd < s_to - 0.5) {
                    continue;
                }
                let odo = train.odo + sd;
                let sig_id = self.map.signals[sig].id.clone();
                if train.signal_routes.iter().any(|e| e.signal == sig_id && (e.odo - odo).abs() < 1.0) {
                    continue;
                }
                let Some((index, partial)) = self.match_route(sig, &route[i..], Self::shunts_to(train, sd)) else {
                    self.stats.routes_unmatched += 1;
                    continue;
                };
                self.switches.set_path(&self.map.signals[sig].routes[index - 1].segments);
                self.hold_route(train, sig, index, odo);
                let mut entry = RouteEntry {
                    signal: sig_id,
                    route: index,
                    target: self.map.signals[sig].routes[index - 1].target.clone().unwrap_or_default(),
                    odo,
                    segment: seg,
                    clear_at: self.shown_at(train, sig),
                    tt: self.timetable_limit(train, sd),
                    on_sight: self.on_sight(train, sd, sig),
                    allow_occupied: train.on_sight_now,
                    shown: None,
                    speed: None,
                    ai_speed: None,
                    self_block: None,
                    aspect: self.choose_aspect(train, sig, index, odo, s_to, &train.recent_signals),
                    came_from: train.recent_signals.clone(),
                    choose_at: self.choose_at(sig),
                };
                let path = self.path_signals(train, i, d, s_to);
                self.route_speed(&mut entry, sig, &path);
                if entry.speed.is_some() {
                    self.stats.signal_limits += 1;
                }
                self.stats.routes_set += 1;
                if partial {
                    self.stats.routes_partial += 1;
                }
                self.notify_route_set(train, &entry);
                train.departure_offsets.retain(|o| o.0 != sig);
                train.recent_signals.push(self.map.signals[sig].name.clone().unwrap_or_default());
                if train.recent_signals.len() > FROM_LOOKBACK {
                    train.recent_signals.remove(0);
                }
                train.signal_routes.push(entry);
            }
        }
    }

    /// The interlocking route a signal at `odo` takes its aspect from, with the train's
    /// authority ending s_end metres ahead of its front. Free is as in InterlockingManager.
    /// _isPartFree: no train there (`physical`) and no route locked. The authority of a train
    /// that has no route yet (it appeared at a platform) is neither.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn choose_aspect(&self, train: &Train, sig: usize, index: usize, odo: f64, s_end: f64, came_from: &[String]) -> Option<Choice> {
        let physical = self.physical.as_ref().expect("physical_occupancy before");
        let authority = train.odo + s_end - odo;
        let own = self.route_pieces(sig, index);
        let destination = self.destination(train, odo - train.odo, sig);
        self.layout.signal_speeds.choose(&self.router, &self.switches, &self.map.signals[sig], came_from, destination.as_deref(), authority, &|pieces| {
            !taken(pieces, physical, train.id) && !self.held_by_others(pieces, train.id, &own)
        })
    }

    /// The game's signal takes its aspect when it shows, the routing time after its route was
    /// locked (RouteSection.onRouteSet), not when the route is set: what is still locked behind
    /// the train ahead then may be free by now. The clients show it the routing time after the
    /// route's message. None: chosen for good at once (no routing time).
    pub(super) fn choose_at(&self, sig: usize) -> Option<f64> {
        let wait = self.layout.clearance.routing_time[sig] - CHOOSE_BEFORE;
        (self.layout.clearance.sequential && wait > 0.0).then(|| self.clock.minutes + wait / 60.0)
    }

    /// Signals about to show choose their aspect for good.
    pub(super) fn settle_aspects(&mut self, train: &mut Train, now: f64) {
        if !train.signal_routes.iter().any(|e| e.choose_at.is_some_and(|t| t <= now)) {
            return;
        }
        self.physical_occupancy(train);
        let map = self.map.clone();
        let s_end = train.eoa - train.odo;
        let mut routes = std::mem::take(&mut train.signal_routes);
        for e in routes.iter_mut().filter(|e| e.choose_at.is_some_and(|t| t <= now)) {
            e.choose_at = None;
            let Some(&sig) = map.signal_index.get(&e.signal) else { continue };
            let Some(i) = train.route.iter().position(|&seg| seg == e.segment).filter(|_| e.odo > train.odo - 0.5) else { continue };
            let aspect = self.choose_aspect(train, sig, e.route, e.odo, s_end, &e.came_from);
            if aspect != e.aspect {
                e.aspect = aspect;
                let path = self.path_signals(train, i, map.signals[sig].distance, s_end);
                self.route_speed(e, sig, &path);
                self.stats.aspects_settled += 1;
                self.notify_route_set(train, e);
            }
        }
        train.signal_routes = routes;
    }

    /// New routes behind the first `known`: signals of interlockings with aspectUpgrade
    /// (Uhlandstrasse) up to three routes before them choose again and may show more.
    pub(super) fn upgrade_aspects(&mut self, train: &mut Train, known: usize, s_end: f64) {
        self.physical_occupancy(train);
        let map = self.map.clone();
        let mut routes = std::mem::take(&mut train.signal_routes);
        let first = known.saturating_sub(MATCH_LOOKAHEAD_SECTIONS - 1);
        for e in &mut routes[first..known] {
            if e.odo <= train.odo || !e.aspect.as_ref().is_some_and(|c| c.upgrade) {
                continue;
            }
            let Some(&sig) = map.signal_index.get(&e.signal) else { continue };
            let Some(i) = train.route.iter().position(|&seg| seg == e.segment) else { continue };
            let aspect = self.choose_aspect(train, sig, e.route, e.odo, s_end, &e.came_from);
            if aspect == e.aspect {
                continue;
            }
            let mut new = RouteEntry { aspect, ..e.clone() };
            let path = self.path_signals(train, i, map.signals[sig].distance, s_end);
            self.route_speed(&mut new, sig, &path);
            // never less than shown before: the train may be too close to brake for it
            if new.speed.unwrap_or(f64::INFINITY) >= e.speed.unwrap_or(f64::INFINITY) {
                *e = new;
                self.notify_route_set(train, e);
            }
        }
        train.signal_routes = routes;
    }

    /// The signal's speed for the entry's route; a self-block signal that shows another
    /// speed with one free block keeps both (see follow_self_block).
    pub(super) fn route_speed(&mut self, entry: &mut RouteEntry, sig: usize, path: &[usize]) {
        let map = self.map.clone();
        let aspect = entry.aspect.as_ref().and_then(|c| c.aspect.as_deref());
        let (mut speed, mut one) = self.layout.signal_speeds.speeds(&map.signals[sig], entry.route, path, aspect, entry.on_sight);
        if let Some(tt) = entry.tt {
            // the stop's timetable speed limit (RouteSection.getTimetableSpeedLimit): the
            // signal shows at most that much (MainSignal.getSpeedLimit)
            speed = Some(speed.map_or(tt, |v| v.min(tt)));
            one = Some(one.map_or(tt, |v| v.min(tt)));
        }
        entry.speed = speed;
        entry.self_block = if one != speed { Some((speed, one)) } else { None };
        // a self-block signal goes with the free blocks each game sees, one at stop has no speed
        let signal = &map.signals[sig];
        let from_interlocking = aspect.is_some_and(|a| signal.route_speeds.as_ref().is_some_and(|p| p.interlocking_limit(a).is_some()));
        entry.shown = if signal.auto_block && !from_interlocking {
            None
        } else {
            let section = self.layout.signal_speeds.signals_on_route(sig, entry.route);
            let shown = self.layout.signal_speeds.shown_aspect(signal, entry.route, &section, aspect, entry.on_sight);
            shown.filter(|a| !signal.is_stop_aspect(a)).map(str::to_string)
        };
        let aspect = entry.shown.as_deref().or(aspect);
        entry.ai_speed = signal.aspects_ai.iter().find(|a| Some(a.0.as_str()) == aspect).map(|a| a.1);
    }

    /// Where the trains physically are (no reservations), with `extra` (the train being
    /// updated, out of the map meanwhile).
    pub(super) fn physical_occupancy(&mut self, extra: &Train) -> &Occupancy {
        if self.physical.is_none() {
            let mut occ: Occupancy = HashMap::new();
            for train in self.trains.values().chain(std::iter::once(extra)) {
                for (s, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length) {
                    let (seg, lo, hi) = self.router.canonical_piece(s, lo, hi);
                    occ.entry(seg).or_default().push((lo, hi, train.id));
                }
            }
            self.physical = Some(occ);
        }
        self.physical.as_ref().unwrap()
    }

    /// Self-block signals ahead show their speed for the free blocks now
    /// (MainSignal.updateAutoBlockAspect, until the train has entered the route).
    pub(super) fn follow_self_block(&mut self, train: &mut Train, occupancy: &Occupancy) {
        if !train.signal_routes.iter().any(|e| e.self_block.is_some() && e.odo > train.odo) {
            return;
        }
        let map = self.map.clone();
        self.physical_occupancy(train);
        let physical = self.physical.take().unwrap();
        for e in train.signal_routes.iter_mut() {
            let Some((free, one)) = e.self_block else { continue };
            if e.odo <= train.odo {
                continue;
            }
            let Some(sig) = map.signal(&e.signal) else { continue };
            let blocks = self.layout.self_block.free_blocks(&self.router, sig, train.id, occupancy, &physical);
            let speed = if blocks == 1 { one } else { free };
            if blocks == 1 && e.speed != speed {
                self.stats.one_block_aspects += 1;
            }
            e.speed = speed;
        }
        self.physical = Some(physical);
    }

    /// Signals on the train's path after the one at distance d of train.route[i], up to
    /// MATCH_LOOKAHEAD_SECTIONS main signals (the interlocking's look-ahead) and no further
    /// than the train's authority (s_end from its front): the clients' interlocking only
    /// knows the routes given so far, and picks the aspect from those.
    pub(super) fn path_signals(&self, train: &Train, i: usize, d: f64, s_end: f64) -> Vec<usize> {
        let mut result = Vec::new();
        let mut mains = 0;
        let mut s = train.route[..i].iter().map(|&seg| self.router.length(seg)).sum::<f64>() - train.front.1;
        for k in i..train.route.len() {
            for &sig in self.map.signals_by_segment.get(&train.route[k]).map(|v| v.as_slice()).unwrap_or(&[]) {
                if k == i && self.map.signals[sig].distance <= d + 1e-6 {
                    continue;
                }
                if s + self.map.signals[sig].distance > s_end + 1.0 {
                    return result;
                }
                result.push(sig);
                if !self.map.signals[sig].routes.is_empty() {
                    mains += 1;
                    if mains >= MATCH_LOOKAHEAD_SECTIONS {
                        return result;
                    }
                }
            }
            s += self.router.length(train.route[k]);
        }
        result
    }

    /// Cancel the routes ahead of the front, except those keep(entry) accepts.
    pub(super) fn cancel_routes(&mut self, train: &mut Train, keep: &mut dyn FnMut(&Train, &RouteEntry) -> bool) {
        let routes = std::mem::take(&mut train.signal_routes);
        let mut still = Vec::new();
        for e in routes {
            if e.odo > train.odo && !keep(train, &e) {
                self.stats.routes_cancelled += 1;
                train.held.retain(|h| (h.signal_odo - e.odo).abs() > 0.5);
                self.notify_route_cancel(train, &e);
            } else {
                still.push(e);
            }
        }
        train.signal_routes = still;
    }

    pub(super) fn cancel_all_routes(&mut self, train: &mut Train) {
        self.cancel_routes(train, &mut |_, _| false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use mp_proto::msg;
    use super::super::testing::{berlin, city};
    use super::super::train::Held;
    use crate::gamedata::GameData;
    use crate::mapdata::MapData;
    use crate::world::clock::WorldClock;

    /// Routes that end at a signal for shunting trains are for those only: on the others' way the
    /// sign (Hamburg's "Halt fuer Kehrfahrten" before Roedingsmarkt) would stay at stop.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn only_shunting_trains_get_shunting_routes() {
        for (name, start) in [("Hamburg", 14.5 * 60.0), ("Berlin", 7.0 * 60.0)] {
            let Some(mut tr) = city(name, start) else {
                println!("SKIP: no {name} data");
                continue;
            };
            // every sign on the way of another route: past it, up to it, and past it to a stop behind
            let mut signs = 0;
            for (i, sig) in tr.map.signals.iter().enumerate() {
                for (n, short) in sig.routes.iter().enumerate().filter(|(_, r)| r.shunting) {
                    let Some((o, over)) = sig.routes.iter().enumerate().find(|(_, r)| !r.shunting && r.segments == short.segments) else { continue };
                    let (short, long) = (tr.length_of_route(i, n + 1), tr.length_of_route(i, o + 1));
                    assert!(short + 1.0 < long, "{}: {short} {long}", sig.id);
                    let matched = |to: Option<f64>| tr.match_route(i, &over.segments, to);
                    assert_eq!(matched(None), Some((o + 1, false)), "{}", sig.id);
                    assert_eq!(matched(Some(long)), Some((o + 1, false)), "{}", sig.id);
                    assert_eq!(matched(Some(short - 5.0)), Some((n + 1, false)), "{}", sig.id);
                    signs += 1;
                }
            }
            let (mut past, mut shunting) = (0, 0);
            for _ in 0..(20 * 60 * 2) {
                tr.clock.advance(0.5);
                tr.update(0.5);
                for (kind, d) in std::mem::take(&mut tr.events) {
                    let Some(t) = tr.trains.get(&(d.int("trainId") as u16)).filter(|_| kind == msg::ROUTE_SET) else { continue };
                    let Some(e) = t.signal_routes.iter().find(|e| e.signal == d.str("signal")) else { continue };
                    let sig = &tr.map.signals[tr.map.signal_index[&e.signal]];
                    let route = &sig.routes[e.route - 1];
                    let others = sig.routes.iter().any(|r| !r.shunting && r.segments == route.segments);
                    if route.shunting && others {
                        assert!(Traffic::shunts_to(t, e.odo - t.odo).is_some(), "train {} ({}) at {}", t.id, t.describe(), e.signal);
                        shunting += 1;
                    } else if sig.routes.iter().any(|r| r.shunting && r.segments == route.segments) {
                        past += 1;
                    }
                }
            }
            println!("{name}: {signs} signs, {past} routes past one, {shunting} for shunting trains");
            assert!(name != "Hamburg" || (signs > 0 && past > 0), "{signs} signs, {past} routes");
        }
    }

    /// `allowOccupied`: the aspect into a platform or siding also shows with a train standing there
    /// (InterlockingManager._isTargetFree), not that of the next route in the list.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn an_occupied_track_keeps_its_aspect() {
        let Some(mut tr) = city("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 7.0 * 60.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let map = tr.map.clone();
        for (signal, track, route) in [("PB#A2", "PB Gl4c", "a2-4"), ("PB#A2", "PB Gl3c", "a2-3"), ("HMS#A1", "HMS Gl6a", "a1-6")] {
            let sig = map.signals.iter().find(|s| s.name.as_deref() == Some(signal)).unwrap();
            let from = (sig.segment.unwrap(), sig.distance);
            let path = tr.positions_of(track).into_iter().filter_map(|to| tr.router.path(from, to));
            let path = path.min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
            tr.switches.set_path(&path.1);
            for free in [true, false] {
                let choice = tr.layout.signal_speeds.choose(&tr.router, &tr.switches, sig, &[], None, 0.0, &|_| free).unwrap();
                assert_eq!((choice.route.as_str(), choice.aspect.as_deref()), (route, Some("Hp4")), "{signal} to {track}, free: {free}");
            }
        }
    }

    /// Aspects look at trains and locked routes; the authority of a train that appeared at a
    /// platform is no route (K#N1 behind a train that starts at Krumme Lanke).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn authority_without_a_route_does_not_lower_an_aspect() {
        let Some(mut tr) = berlin(12.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        for _ in 0..240 {
            tr.clock.advance(0.5);
            tr.update(0.5);
        }
        let map = tr.map.clone();
        let named = |name: &str| map.signals.iter().position(|s| s.name.as_deref() == Some(name)).unwrap();
        let (n1, d1) = (named("K#N1"), named("K#D1"));
        let to_d1 = map.signals[n1].routes.iter().position(|r| r.target.as_deref() == Some(map.signals[d1].id.as_str())).unwrap() + 1;
        tr.switches.set_path(&map.signals[n1].routes[to_d1 - 1].segments);
        tr.switches.set_path(&map.signals[d1].routes[0].segments);
        let marker = &map.signals[named("K Gl1a")];
        let track = tr.router.canonical_piece(marker.segment.unwrap(), 0.0, marker.distance);
        let mut ids: Vec<u16> = tr.trains.keys().copied().collect();
        ids.sort();
        let (own, other) = (tr.trains.remove(&ids[0]).unwrap(), ids[1]);
        tr.trains.retain(|id, _| *id == other);
        tr.gone.clear();
        tr.physical = Some(Occupancy::new());
        let choice = |tr: &Traffic| tr.choose_aspect(&own, n1, to_d1, own.odo + 200.0, 300.0, &[]).unwrap().route;
        let t = tr.trains.get_mut(&other).unwrap();
        t.held.clear();
        t.reserved = vec![(track.0, track.1, track.2, t.odo + 100.0)];
        assert_eq!(choice(&tr), "n1-1a", "only authority");
        let held = Held { pieces: vec![track], locks: vec![], signal_odo: 0.0, end_odo: 0.0, release: 0.1, left_at: None, turned: true };
        tr.trains.get_mut(&other).unwrap().held.push(held);
        assert_eq!(choice(&tr), "n1", "a locked route");
        tr.trains.get_mut(&other).unwrap().held.clear();
        tr.physical.as_mut().unwrap().insert(track.0, vec![(track.1, track.2, other)]);
        assert_eq!(choice(&tr), "n1", "a train");
    }

    /// A signal's aspect is chosen when it shows, not when its route is locked: the train ahead
    /// may have freed a part by then. The clients get the final choice before they show it.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn signals_choose_their_aspect_when_they_show() {
        let Some(mut tr) = berlin(5.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut before: HashMap<(u16, String, i64), (Option<Choice>, bool)> = HashMap::new();
        let (mut changed, mut blocked) = (0, false);
        for _ in 0..(40 * 60 * 5) {
            tr.clock.advance(0.2);
            tr.update(0.2);
            // the traffic rarely does it by itself: a route set as if a part of its way was locked
            if !blocked {
                let open = tr.trains.values_mut().flat_map(|t| t.signal_routes.iter_mut()).find(|e| e.choose_at.is_some() && e.aspect.is_some());
                if let Some(e) = open {
                    (e.aspect, blocked) = (None, true);
                }
            }
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                for e in &t.signal_routes {
                    assert!(e.choose_at.is_none_or(|at| at > now - 0.5 / 60.0), "train {} {}: not chosen in time", t.id, e.signal);
                    let key = (t.id, e.signal.clone(), e.odo.round() as i64);
                    let old = before.insert(key, (e.aspect.clone(), e.choose_at.is_some()));
                    if let Some((aspect, open)) = old.filter(|o| o.0 != e.aspect) {
                        let upgrade = aspect.as_ref().is_some_and(|c| c.upgrade);
                        assert!(open || upgrade, "train {} {}: changed after it showed", t.id, e.signal);
                        changed += open as usize;
                    }
                }
            }
            if changed > 0 && tr.stats.aspects_settled > 0 {
                return;
            }
        }
        panic!("no aspect changed before it showed");
    }

    /// Routes to a stop with forceOnSight are on sight where the signal has an aspect for that,
    /// with this aspect's speed.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn stops_that_ask_for_on_sight() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
        let (Some(map), Some(data)) = (crate::maps::find_export("Hamburg", &dir), crate::maps::find_data("Hamburg", &dir)) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let (mut map, mut data) = (MapData::load(&map).unwrap(), GameData::load(&data).unwrap());
        // the signals' answers as a new export has them: half of them stay at stop
        for (i, s) in map.signals.iter_mut().enumerate() {
            if let Some(p) = s.route_speeds.as_mut() {
                p.on_sight = Some(if i % 2 == 0 { ("H4".into(), Some(20.0)) } else { ("H1".into(), Some(0.0)) });
            }
        }
        // none of its regular trips has such a stop: every fourth one gets some
        for t in data.timetables.values_mut().filter(|t| t.id % 4 == 0) {
            for s in Arc::make_mut(t).stops.iter_mut().skip(2).step_by(2) {
                s.force_on_sight = true;
            }
        }
        let off_map = data.mark_off_map(&map);
        let clock = WorldClock::new(crate::dates::parse_iso("2026-12-21").unwrap(), 12.0 * 60.0, 1.0);
        let mut tr = Traffic::new(Arc::new(map), Arc::new(data), clock, 3, 1, off_map);
        let (mut forced, mut plain, mut stop) = (0, 0, 0);
        for _ in 0..(15 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            for (kind, d) in std::mem::take(&mut tr.events) {
                if kind != msg::ROUTE_SET {
                    continue;
                }
                let Some(t) = tr.trains.get(&(d.int("trainId") as u16)) else { continue };
                let Some(e) = t.signal_routes.iter().find(|e| e.signal == d.str("signal")) else { continue };
                let points = t.stop_points();
                let Some(p) = points.iter().find(|p| p.s > e.odo - t.odo).or(points.last()) else { continue };
                let asks = t.stop_at(p.key).force_on_sight;
                let clears = tr.map.signal_index[&e.signal] % 2 == 0;
                assert_eq!(d.int("onSight") == 1, asks && clears, "train {} at {}", t.id, e.signal);
                if asks && clears {
                    assert_eq!(e.speed, Some(e.tt.unwrap_or(20.0).min(20.0)));
                    forced += 1;
                } else if asks {
                    stop += 1;
                } else {
                    plain += 1;
                }
            }
        }
        println!("{forced} routes on sight, {stop} at signals that would stay at stop, {plain} others");
        assert!(forced > 20 && stop > 20 && plain > 100);

        // shuntingMode counts from its stop on, until a stop ends it
        let mut trip = tr.data.timetables.values().find(|t| t.real.len() > 4 && t.stops.iter().all(|s| !s.force_on_sight)).unwrap().as_ref().clone();
        let real = trip.real.clone();
        (trip.stops[real[1]].shunting_mode, trip.stops[real[3]].shunting_mode) = (Some(true), Some(false));
        assert_eq!([0, 1, 2, 3, 4].map(|i| trip.on_sight(i)), [false, true, true, false, false]);
    }
}
