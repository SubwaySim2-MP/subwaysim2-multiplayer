//! The way to the next stop, and the ways to the stops after it.

use std::sync::Arc;

use super::authority::conflicts;
use super::train::{Leg, State, StopKey, Train};
use super::{Traffic, END_TO_BOGIE};
use crate::mapdata::SegId;
use crate::world::routing::{Piece, Pos};
use crate::world::selfblock::Occupancy;

/// `Train::waiting_for` where the timetable's direction leads nowhere
pub const NO_WAY: &str = "no way on in the timetable's direction";
const NO_WAY_RETRY: f64 = 5.0; // s: ControlCenterTrip._nextStopRetryCooldown
const REVERSE_PENALTY: f64 = 2000.0; // m: prefer paths without reversing mid-trip
const SECTIONS_AHEAD: usize = 10; // a trip plans the way to one more stop while it has at most as many route sections (ControlCenterTrip.executeCurrentCommand)

/// What a planning step aims for: a stop's station and platforms.
pub(super) struct StopSpec {
    pub(super) station: String,
    pub(super) platform: Option<String>,
    pub(super) alts: Vec<String>,
    pub(super) any_platform: bool,
    /// track the way there runs over
    pub(super) via: Vec<SegId>,
    /// only in this platform direction
    pub(super) direction: Option<usize>,
    pub(super) key: StopKey,
}

impl StopSpec {
    pub(super) fn platforms(&self) -> Vec<String> {
        self.platform.iter().chain(self.alts.iter()).cloned().collect()
    }
}

impl Traffic {
    /// Is the platform track a train would stand on at pos used by another train?
    fn stop_span_taken(&self, train: &Train, pos: Pos, occupancy: &Occupancy) -> bool {
        let trail = self.router.trail_behind(pos, train.length);
        let pieces: Vec<Piece> = self
            .router
            .tail_of(pos, &trail, train.length)
            .into_iter()
            .map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi))
            .collect();
        conflicts(&pieces, occupancy, Some(train.id)).is_some()
    }

    /// Path from the train to its next stop; may reverse first (at the stop it is at). With
    /// occupancy, platforms where another train stands are avoided if possible.
    pub(super) fn plan_leg(&mut self, train: &Train, allow_reverse: bool, occupancy: Option<&Occupancy>) -> Option<Leg> {
        let spec = self.spec_of(train, train.stop_key());
        self.plan_leg_to(train, &spec, allow_reverse, occupancy)
    }

    /// The stops the train passes without stopping on its way to a stop, in order.
    fn passed_before(train: &Train, key: StopKey) -> Vec<StopKey> {
        let trip = &train.chain[key.trip];
        let mut out: Vec<StopKey> = (0..key.real)
            .rev()
            .take_while(|&i| trip.passes(i))
            .map(|real| StopKey { trip: key.trip, real })
            .take_while(|k| train.state == State::Running || train.leg.as_ref().is_none_or(|l| l.stop.trip != k.trip || k.real > l.stop.real))
            .filter(|k| train.state != State::Running || train.vias.iter().any(|v| v.0 == *k))
            .collect();
        out.reverse();
        out
    }

    /// The way from a position over the stop points of the stops it passes: metres, segments,
    /// the position behind them and their distances. None: no such way without turning.
    /// `timetabled`: past each stop in the direction the timetable gives.
    fn way_over(&self, start: Pos, vias: &[StopKey], train: &Train, timetabled: bool) -> Option<(f64, Vec<SegId>, Pos, Vec<(StopKey, f64)>)> {
        let (mut length, mut segments, mut at, mut out) = (0.0, vec![start.0], start, Vec::new());
        for &key in vias {
            let spec = self.spec_of(train, key);
            let candidates = self.router.stop_candidates(&spec.station, &spec.platforms(), Some(train.length));
            let only = self.timetabled_direction(train, key).filter(|_| timetabled);
            let (_, way, segs, pos) = candidates
                .into_iter()
                .filter(|c| only.is_none_or(|d| d == c.1))
                .filter_map(|(platform, _, pos)| {
                    let (way, segs) = self.router.path_over(at, pos, &spec.via)?;
                    Some((way + if Some(&platform) != spec.platform.as_ref() { 1e5 } else { 0.0 }, way, segs, pos))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))?;
            length += way;
            segments.extend_from_slice(&segs[1..]);
            out.push((key, length));
            at = pos;
        }
        Some((length, segments, at, out))
    }

    pub(super) fn plan_leg_to(&mut self, train: &Train, stop: &StopSpec, allow_reverse: bool, occupancy: Option<&Occupancy>) -> Option<Leg> {
        let vias = Self::passed_before(train, stop.key);
        let mut leg = None;
        if !vias.is_empty() {
            leg = self.plan_leg_over(train, stop, &vias, allow_reverse, occupancy, false);
        }
        let leg = leg.or_else(|| self.plan_leg_over(train, stop, &[], allow_reverse, occupancy, false));
        match self.timetabled_direction(train, stop.key) {
            Some(direction) if !stop.any_platform && leg.as_ref().is_none_or(|l| l.direction != direction) => {
                self.plan_leg_timetabled(train, stop.key, &vias, allow_reverse, occupancy)
            }
            _ => leg,
        }
    }

    /// The platform direction in which the train has to come into a stop: the game turns it where
    /// the timetable has a turn and nowhere else, however long the way is then
    /// (Timetable.getInitialDirection, ControlCenterTrip._createRouteSectionsTo). None at the
    /// first stop of a trip: the export doesn't have the turns between two trips.
    fn timetabled_direction(&self, train: &Train, key: StopKey) -> Option<usize> {
        let trip = train.chain.get(key.trip).filter(|_| key.real > 0)?;
        let known = self.directions.borrow().get(&trip.id).cloned();
        let directions = known.unwrap_or_else(|| {
            // not from a platform the train has changed to since
            let planned = self.data.timetables.get(&trip.id).filter(|t| t.stops.len() == trip.stops.len()).unwrap_or(trip);
            let directions = self.stop_directions(planned).map(Arc::new);
            self.directions.borrow_mut().insert(trip.id, directions.clone());
            directions
        })?;
        directions.get(*trip.real.get(key.real)?).copied()
    }

    /// The way to a stop in the timetable's directions. The game plans it from stop to stop: with no
    /// way to one of them it ends at the one before, also where the train would not stop.
    fn plan_leg_timetabled(&mut self, train: &Train, key: StopKey, passed: &[StopKey], allow_reverse: bool, occupancy: Option<&Occupancy>) -> Option<Leg> {
        let stops: Vec<StopKey> = passed.iter().copied().chain([key]).collect();
        (0..stops.len()).rev().find_map(|i| {
            let direction = self.timetabled_direction(train, stops[i]);
            let spec = StopSpec { alts: vec![], any_platform: true, direction, ..self.spec_of(train, stops[i]) };
            self.plan_leg_over(train, &spec, &stops[..i], allow_reverse, occupancy, true)
        })
    }

    /// Is there no way on from here in the timetable's direction? The train stays, as in the game,
    /// which tries again every 5 s (executeCurrentCommand).
    pub(super) fn no_way_on(&mut self, train: &mut Train, now: f64) -> bool {
        if train.has_way_on() {
            return false;
        }
        if now >= train.no_way_until {
            let Some(key) = self.peek_next_stop(train).filter(|k| self.timetabled_direction(train, *k).is_some()) else { return false };
            let spec = self.spec_of(train, key);
            let any = StopSpec { any_platform: true, ..self.spec_of(train, key) };
            // with no way in the other direction either the stop is skipped (`leave`)
            if self.plan_leg_to(train, &spec, true, None).is_some() || self.plan_leg_to(train, &any, true, None).is_none() {
                return false;
            }
            train.no_way_until = now + NO_WAY_RETRY / 60.0;
        }
        train.waiting_for = Some(NO_WAY);
        true
    }

    fn plan_leg_over(&mut self, train: &Train, stop: &StopSpec, passed: &[StopKey], allow_reverse: bool, occupancy: Option<&Occupancy>, timetabled: bool) -> Option<Leg> {
        type Way = (f64, f64, Arc<Vec<SegId>>, bool, String, usize, Vec<(StopKey, f64)>, bool);
        let mut best: Option<Way> = None;
        // the best one that neither turns nor is stranded, and whether the timetable's platform is
        let mut onward: Option<Way> = None;
        let mut platform_stranded = false;
        let reverse_options: &[bool] = if allow_reverse { &[false, true] } else { &[false] };
        for &reverse_first in reverse_options {
            let start = if reverse_first {
                let pieces = self.router.tail_of(train.front, &train.trail, train.length);
                let (tail_seg, tail_lo, _) = *pieces.last().unwrap();
                match self.router.reverse(tail_seg) {
                    Some(r) => (r, self.router.length(tail_seg) - tail_lo),
                    None => continue,
                }
            } else {
                train.front
            };
            let Some((before, first, from, vias)) = self.way_over(start, passed, train, timetabled) else { continue };
            for (platform, direction, pos) in self.router.stop_candidates(&stop.station, &stop.platforms(), Some(train.length)) {
                if stop.direction.is_some_and(|d| d != direction) {
                    continue;
                }
                let pos = self.coupling_point(train, stop.key, &platform, direction, pos);
                let Some((length, segments)) = self.router.path_over(from, pos, &stop.via) else { continue };
                let length = before + length;
                let mut cost = length
                    + if reverse_first { REVERSE_PENALTY } else { 0.0 }
                    // the game keeps the timetable's platform unless it switches (see maybe_replan)
                    + if Some(&platform) != stop.platform.as_ref() { 1e5 } else { 0.0 };
                if let Some(occ) = occupancy {
                    if self.stop_span_taken(train, pos, occ) {
                        cost += 1e6;
                    }
                }
                let stranded = self.router.passes_dead_end(from, pos, &segments);
                platform_stranded |= stranded && !reverse_first && Some(&platform) == stop.platform.as_ref();
                let segments = if passed.is_empty() { segments } else { Arc::new([&first[..], &segments[1..]].concat()) };
                let way = (cost, length, segments, reverse_first, platform, direction, vias.clone(), stranded);
                if !stranded && !reverse_first && onward.as_ref().is_none_or(|b| cost < b.0) {
                    onward = Some(way.clone());
                }
                if best.as_ref().is_none_or(|b| cost < b.0) {
                    best = Some(way);
                }
            }
        }
        if best.is_none() && !passed.is_empty() {
            return None;
        }
        // On to the timetable's platform there is only a way past a signal where routes end. The game
        // finds none there (or stops at that signal): another platform then, but no turning where
        // the timetable has none. (At its first stop a trip may start the other way round.)
        let turns_unplanned = stop.key.real > 1 && !train.stop_at(StopKey { real: stop.key.real - 1, ..stop.key }).turn_around;
        let stranded = platform_stranded && best.as_ref().is_some_and(|b| b.7 || b.3 && turns_unplanned);
        if stranded && onward.is_some() {
            best = onward;
        } else if (best.is_none() || stranded) && !stop.any_platform {
            // the listed platforms cannot be reached (game data): any platform of the station
            let listed = stop.platforms();
            let others: Vec<String> = self
                .map
                .stations
                .get(&stop.station)
                .map(|st| st.platforms.iter().map(|p| p.number.clone()).filter(|p| !listed.contains(p)).collect())
                .unwrap_or_default();
            if !others.is_empty() {
                let alt = StopSpec {
                    station: stop.station.clone(),
                    platform: stop.platform.clone(),
                    alts: others,
                    any_platform: true,
                    via: stop.via.clone(),
                    direction: stop.direction,
                    key: stop.key,
                };
                if let Some(leg) = self.plan_leg_to(train, &alt, allow_reverse && !stranded, occupancy).filter(|l| !stranded || !l.stranded) {
                    self.stats.platform_fallback += 1;
                    return Some(leg);
                }
            }
        }
        let (_, length, segments, reverse_first, platform, direction, vias, stranded) = best?;
        Some(Leg { segments, length, stop: stop.key, reverse_first, platform, direction, vias, stranded })
    }

    /// The route sections of the train's trip (#ControlCenterTrip.routeSections): those up to the
    /// last stop planned, and those it has not left yet (RouteSection.onTrainHasLeft). Also
    /// the odo at which it leaves the next one.
    fn route_sections(&self, train: &Train) -> (usize, f64) {
        let last_stop = train.stop_points().last().map_or(0.0, |p| p.s);
        let ends: Vec<f64> = self.signals_along(train, 0.0, last_stop).iter().filter(|x| x.2 && self.ends_section_of(train, x.0, x.1)).map(|x| x.0).collect();
        // the ends of sections under the train, in m behind its front; it reaches to its last bogie
        let length = train.length - END_TO_BOGIE;
        let mut under: Vec<f64> = Vec::new();
        let mut back = 0.0;
        for (seg, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length) {
            let ends = |i: usize| self.ends_section(i) && !self.map.signals[i].shunting_sign;
            for &i in self.map.signals_by_segment.get(&seg).into_iter().flatten().filter(|&&i| ends(i)) {
                let d = self.map.signals[i].distance;
                if lo < d && d < hi && back + hi - d < length {
                    under.push(back + hi - d);
                }
            }
            back += hi - lo;
        }
        let next = under.iter().map(|b| length - b).chain(ends.first().map(|s| s + length)).fold(f64::INFINITY, f64::min);
        (ends.len() + under.len() + 1, train.odo + next)
    }

    /// Plan on behind the stop the train runs to or stands at, as the game does: its trip has
    /// the route sections to one more stop while there are at most ten of them, and those of
    /// the next trip too, up to where the train changes ends.
    pub(super) fn plan_ahead(&mut self, train: &mut Train) {
        if train.ahead_end || train.odo < train.ahead_from {
            return;
        }
        loop {
            let stands = train.state == State::Dwell;
            let (sections, next_left) = self.route_sections(train);
            if sections > SECTIONS_AHEAD {
                train.ahead_from = next_left;
                return;
            }
            let Some(here) = train.leg.clone() else { return };
            let last = match train.ahead.back().or(train.next_leg.as_ref().filter(|_| stands)) {
                Some(leg) => leg.clone(),
                None if stands => Leg { stop: train.stop_key(), ..here },
                None => here,
            };
            if stands && !train.has_way_on() {
                // from where it stands: a player may stop short of the stop point
                train.route = vec![train.front.0];
                train.target = Some(0.0);
                train.vias.clear();
            }
            let s_last = train.stop_points().last().map_or(0.0, |p| p.s);
            let Some(leg) = self.pos_at(train, s_last).and_then(|pos| self.leg_after(train, &last, pos)) else {
                train.ahead_end = true;
                return;
            };
            train.route.extend_from_slice(&leg.segments[1..]);
            let odo = train.odo;
            train.vias.extend(leg.vias.iter().map(|&(key, s)| (key, odo + s_last + s)));
            train.ahead.push_back(leg);
        }
    }

    /// The leg behind another one that ends at `pos`. None: the train changes ends there, or
    /// has no way on.
    fn leg_after(&mut self, train: &mut Train, last: &Leg, pos: Pos) -> Option<Leg> {
        let key = Self::key_after(train, last.stop)?;
        let first = train.stop_at(key);
        if key.trip > last.stop.trip && first.is_where(train.stop_at(last.stop), &last.platform) {
            return Some(Leg { segments: Arc::new(vec![pos.0]), length: 0.0, stop: key, reverse_first: false, vias: vec![], ..last.clone() });
        }
        // as if it stood there
        let end = train.route.iter().position(|&seg| seg == pos.0)?;
        let trail = [&train.trail[..], &train.route[1..(end + 1).max(1)]].concat();
        let front = std::mem::replace(&mut train.front, pos);
        let trail = std::mem::replace(&mut train.trail, trail);
        let state = std::mem::replace(&mut train.state, State::Dwell);
        let leg = train.leg.replace(last.clone());
        let spec = self.spec_of(train, key);
        let next = self.plan_leg_to(train, &spec, true, None);
        (train.front, train.trail, train.state, train.leg) = (front, trail, state, leg);
        next.filter(|l| !l.reverse_first && l.length > 0.0)
    }

    /// Advance the timetable pointer to the next stop the train stops at (next trip at a trip's end).
    pub(super) fn next_stop(&mut self, train: &mut Train) -> NextStop {
        train.stop_index += 1;
        if train.stop_index >= train.n_real() {
            self.stats.trips_done += 1;
            train.trip_index += 1;
            train.stop_index = 0;
            if train.trip().is_none() {
                return NextStop::End;
            }
            if train.trip().is_some_and(|t| t.is_service_run) {
                train.load = 0.0; // whoever is still on board gets off before a service run
            }
            // a chained trip usually starts where the last one ended: same stop
            let first = train.stop().unwrap().clone();
            if let Some(leg) = &train.leg {
                if first.is_where(train.stop_at(leg.stop), &leg.platform) {
                    train.depart_at = train.stop_departure(train.stop_key());
                    return NextStop::Same;
                }
            }
        }
        while train.stop_index > 0 && train.chain[train.trip_index].passes(train.stop_index) {
            train.stop_index += 1;
        }
        NextStop::Next
    }
}

pub(super) enum NextStop {
    End,
    Same,
    Next,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use super::super::testing::{berlin, city};
    use super::super::train::Doors;
    use crate::gamedata::Stop;

    /// The server's ways between the stops are the ones the game's directions give
    /// (Timetable.getInitialDirection), for every trip of the week.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trips_run_in_the_directions_of_the_game() {
        for name in ["Berlin", "Hamburg", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(mut tr) = city(name, 10.0 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            tr.ensure_days();
            let mut train = tr.pending.remove(0);
            (train.length, train.trip_index) = (100.0, 0);
            let mut ids: Vec<i64> = tr.data.day_plans.values().flatten().copied().collect();
            ids.sort();
            let (mut seen, mut legs, mut no_way) = (HashSet::new(), 0, HashSet::new());
            for id in ids {
                let trip = tr.data.timetables[&id].clone();
                let pattern: Vec<_> = trip.stops.iter().map(|s| (s.station.clone(), s.platform.clone(), s.direction, s.turn_around)).collect();
                if trip.real.len() < 2 || !seen.insert(pattern) {
                    continue;
                }
                let directions = tr.stop_directions(&trip).expect("the game's rule has a direction");
                train.chain = vec![trip.clone()];
                for i in 0..trip.real.len() - 1 {
                    let (from, to) = (trip.real[i], trip.real[i + 1]);
                    let stop = &trip.stops[from];
                    let front = tr.router.stop_position(&stop.station, stop.platform.as_deref().unwrap(), directions[from], Some(100.0)).unwrap();
                    train.stop_index = i;
                    train.front = front;
                    train.trail = tr.router.trail_behind(front, 100.0);
                    let spec = tr.spec_of(&train, StopKey { trip: 0, real: i + 1 });
                    let here = StopKey { trip: 0, real: i };
                    train.leg = Some(Leg { segments: Arc::new(vec![front.0]), length: 0.0, stop: here, reverse_first: false, platform: String::new(), direction: 1, vias: vec![], stranded: false });
                    let Some(leg) = tr.plan_leg_to(&train, &spec, true, None) else {
                        no_way.insert(format!("{}/{}", stop.station, stop.platform.as_deref().unwrap()));
                        continue;
                    };
                    assert_eq!((leg.reverse_first, leg.direction), (stop.turn_around, directions[to]), "{} -> {}", stop.station, spec.station);
                    legs += 1;
                }
            }
            assert!(legs > 100, "{legs}");
            // Bsa/43: too short for this train. BA/1: see trains_turn_where_the_timetable_says
            no_way.retain(|s| name != "Hamburg" || !["Bsa/43", "BA/1"].contains(&s.as_str()));
            assert!(no_way.is_empty(), "{name}: {no_way:?}");
        }
    }

    /// The timetable's waypoints lead a train over the regular track where another one is
    /// shorter: into Hermannplatz from Schönleinstraße a siding, by 4 m.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_run_over_the_waypoints_of_their_timetable() {
        for (name, stops) in [
            ("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", vec![("ST", "1", "Hpo", "1", 99), ("Hpo", "2", "ST", "2", 127)]),
            ("Berlin", vec![("WA", "1", "S", "1", 615)]),
            ("Hamburg", vec![("HA", "2", "BK", "4", 672)]),
        ] {
            let Some(mut tr) = city(name, 10.0 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            tr.ensure_days();
            let mut train = tr.pending.remove(0);
            (train.length, train.trip_index) = (100.0, 0);
            for (from, from_platform, to, platform, over) in stops {
                let at = |s: &Stop, station: &str, platform: &str| s.station == station && s.platform.as_deref() == Some(platform);
                let (trip, i) = tr
                    .data
                    .timetables
                    .values()
                    .find_map(|t| {
                        let i = (1..t.real.len()).find(|&i| at(&t.stops[t.real[i - 1]], from, from_platform) && at(&t.stops[t.real[i]], to, platform) && !t.stops[t.real[i]].via.is_empty())?;
                        Some((t.clone(), i))
                    })
                    .expect("a trip with a waypoint there");
                train.chain = vec![trip.clone()];
                train.stop_index = i - 1;
                let spec = tr.spec_of(&train, StopKey { trip: 0, real: i });
                let directions = tr.stop_directions(&trip).unwrap();
                let front = tr.router.stop_position(from, from_platform, directions[trip.real[i - 1]], Some(100.0)).unwrap();
                train.front = front;
                train.trail = tr.router.trail_behind(front, 100.0);
                let leg = tr.plan_leg_to(&train, &spec, false, None).unwrap();
                let end = tr.router.stop_position(to, platform, leg.direction, Some(100.0)).unwrap();
                let shortest = tr.router.path(front, end).unwrap();
                println!("{from}/{from_platform} -> {to}/{platform}: {:.1} m, the shortest way {:.1} m, the same: {}", leg.length, shortest.0, shortest.1 == leg.segments);
                assert!(leg.segments.contains(&over), "{to}: {:?}", leg.segments);
                assert!(leg.segments.windows(2).all(|w| tr.map.segments[&w[0]].next.contains(&w[1])));
                let metres: f64 = leg.segments.iter().map(|&s| tr.router.length(s)).sum::<f64>() - front.1 - tr.router.length(end.0) + end.1;
                assert!((metres - leg.length).abs() < 0.01, "{metres} {}", leg.length);
                if to == "Hpo" {
                    assert!(!shortest.1.contains(&over), "the siding is shorter");
                    // from the main track behind the waypoint, and from the siding, there is a way too
                    for (seg, rest) in [(over, vec![over, 97, 52, 54]), (101, vec![101, 97, 52, 54])] {
                        assert_eq!(*tr.router.path_over((seg, 50.0), end, &spec.via).unwrap().1, rest);
                    }
                }
            }
        }
    }

    /// A trip has the route sections to one more stop while there are at most ten of them, those
    /// the train is still in counted (ControlCenterTrip.executeCurrentCommand).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trips_plan_ten_sections_ahead() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut seen = [0; 2];
        for i in 0..(10 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            if i % 20 != 0 {
                continue;
            }
            for t in tr.trains.values().filter(|t| t.state == State::Running && t.driver.is_none()) {
                let (sections, _) = tr.route_sections(t);
                // it moved on after it looked: what it left since can be one section
                if !t.ahead_end {
                    assert!(sections >= SECTIONS_AHEAD, "train {}: only {sections} sections planned", t.id);
                    seen[0] += 1;
                }
                // without the last stop it had room for one more
                let points = t.stop_points();
                if points.len() > 2 {
                    let (before, last) = (points[points.len() - 2].s, points[points.len() - 1].s);
                    let to_last = tr.signals_along(t, before + 0.01, last).iter().filter(|x| x.2 && tr.ends_section_of(t, x.0, x.1)).count();
                    assert!(sections - to_last <= SECTIONS_AHEAD, "train {}: {sections} sections, {to_last} to the last stop", t.id);
                    seen[1] += 1;
                }
            }
        }
        assert!(seen.iter().all(|&n| n > 100), "{seen:?}");
    }

    /// A station can have a name for each line end (Hamburg: BK and BA, detectorStation). A trip from
    /// the other name starts where the last one ended, with open doors, also from an alternative
    /// platform (ControlCenterTrip, Timetable.dontCloseDoorsAtStop).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_station_with_two_names_is_one() {
        let Some(mut tr) = city("Hamburg", 19.0 * 60.0 + 55.0) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let other_name = |a: &Stop, b: &Stop| a.station != b.station && a.track_station == b.track_station;
        let mut alternatives = 0;
        for t in tr.data.timetables.values() {
            let Some(next) = t.followup_id.and_then(|f| tr.data.timetables.get(&f)) else { continue };
            let (Some(last), Some(first)) = (t.stops.last(), next.stops.first()) else { continue };
            if other_name(last, first) {
                assert!(first.is_where(last, first.platform.as_deref().unwrap()) && !first.is_where(last, "99"));
                for alt in &first.alt_platforms {
                    assert!(first.is_where(last, alt), "{}/{alt} -> {}", last.station, first.station);
                    alternatives += 1;
                }
            }
        }
        assert!(alternatives > 0);
        let mut changed = 0;
        for _ in 0..(20 * 60 * 2) {
            let before: HashMap<u16, (Stop, usize, f64)> =
                tr.trains.values().filter(|t| t.doors == Doors::Open).filter_map(|t| Some((t.id, (t.stop()?.clone(), t.trip_index, t.odo)))).collect();
            tr.clock.advance(0.5);
            tr.update(0.5);
            for t in tr.trains.values() {
                let (Some((stop, trip, odo)), Some(now)) = (before.get(&t.id), t.stop()) else { continue };
                if t.trip_index == trip + 1 && other_name(stop, now) && !t.trip().unwrap().is_service_run {
                    assert!(t.state == State::Dwell && t.doors == Doors::Open && t.odo == *odo, "train {} from {} to {}", t.id, stop.station, now.station);
                    changed += 1;
                }
                let waits = t.state == State::Dwell && t.doors != Doors::Open && t.stop_index + 1 >= t.n_real();
                let next = t.chain.get(t.trip_index + 1).filter(|n| !n.is_service_run && !n.real.is_empty());
                assert!(!waits || next.is_none_or(|n| !other_name(now, n.real_stop(0))), "train {} closed its doors at {}", t.id, now.station);
            }
        }
        assert!(changed > 0, "no trip from the other name");
    }
}
