//! Other platforms and detours for trains whose way stays blocked.

use std::sync::Arc;

use mp_proto::msg;

use super::authority::conflicts;
use super::planning::StopSpec;
use super::train::{Leg, RouteEntry, State, StopKey, Train};
use super::{Traffic, REPLAN_ETA};
use crate::gamedata::Detour;
use crate::world::clearance;
use crate::world::crossings::Lock;
use crate::world::routing::Piece;
use crate::world::selfblock::Occupancy;

const REPLAN_AFTER: f64 = 10.0; // s waiting at a signal before trying an alternative platform (ControlCenterTrip)
const REPLAN_RETRY: f64 = 1.0; // s between further tries (the game tries every frame)
const DETOUR_RETRY: f64 = 2.0; // s between looks for a detour (ControlCenterTrip.DETOUR_CHECK_INTERVAL)

impl Traffic {
    /// Blocked for a while: another platform of the stop, or another way to the same one.
    pub(super) fn maybe_replan(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) {
        if !self.other_platform(train, now, occupancy) {
            self.take_detour(train, now, occupancy);
        }
    }

    /// Does the train wait at the end of its routes? The seconds since then
    /// (RouteSection.getWaitingTime).
    fn waited(train: &mut Train, now: f64) -> Option<f64> {
        let since = *train.blocked_since.get_or_insert(now);
        let near = (train.eoa - train.odo).max(0.0) / clearance::ETA_SPEED / 60.0 <= REPLAN_ETA;
        near.then_some((now - since) * 60.0)
    }

    /// ControlCenterTrip.updateAlternativePlatform: a train waiting at the end of its routes
    /// for 10 s, whose next route gets no clearance, runs to the first alternative platform
    /// of its stop (in the timetable's order) whose route would get it.
    fn other_platform(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) -> bool {
        if Self::waited(train, now).is_none_or(|w| w < REPLAN_AFTER) || now < train.replan_at {
            return false;
        }
        // at a stop: the way out of it, planned already
        let at_stop = train.state == State::Dwell;
        let Some(old) = (if at_stop { train.next_leg.clone() } else { train.leg.clone() }) else { return false };
        train.replan_at = now + REPLAN_RETRY / 60.0;
        let s_eoa = (train.eoa - train.odo).max(0.0);
        // the route it waits for leads to a stop it passes: only that one's platforms count
        let passed = train.vias.iter().find(|v| v.1 > train.odo + s_eoa && old.vias.iter().any(|w| w.0 == v.0)).map(|v| v.0);
        if let Some(key) = passed {
            return self.other_platform_to_pass(train, key, &old, s_eoa, occupancy);
        }
        let spec = self.spec_of(train, old.stop);
        let mut found = None;
        for alt in spec.alts.iter().filter(|&p| *p != old.platform) {
            // the same way round as to the timetable's platform (updateAlternativePlatform)
            let direction = Some(old.direction);
            let only =
                StopSpec { station: spec.station.clone(), platform: Some(alt.clone()), alts: vec![], any_platform: true, via: spec.via.clone(), direction, key: old.stop };
            let Some(leg) = self.plan_leg_to(train, &only, false, None) else { continue };
            if self.would_get_clearance(train, &leg, s_eoa, occupancy) {
                found = Some(leg);
                break;
            }
        }
        let Some(leg) = found else { return false };
        self.stats.platform_switches += 1;
        self.switch_way(train, leg);
        true
    }

    /// `other_platform` for a stop the train passes on its way.
    fn other_platform_to_pass(&mut self, train: &mut Train, key: StopKey, old: &Leg, s_eoa: f64, occupancy: &Occupancy) -> bool {
        let (now, alts) = (train.stop_at(key).platform.clone(), train.stop_at(key).alt_platforms.clone());
        let trip = train.chain[key.trip].clone();
        let onward = StopSpec { platform: Some(old.platform.clone()), alts: vec![], any_platform: true, direction: Some(old.direction), ..self.spec_of(train, old.stop) };
        let at = trip.real[key.real];
        for alt in alts.iter().filter(|&p| Some(p) != now.as_ref()) {
            // the train's own timetable gets it, as the game's (Timetable.modifyPlatform); only a
            // way over this one counts, not over the next alternative
            let mut changed = (*trip).clone();
            changed.stops[at].platform = Some(alt.clone());
            changed.stops[at].alt_platforms.clear();
            train.chain[key.trip] = Arc::new(changed);
            if let Some(leg) = self.plan_leg_to(train, &onward, false, None).filter(|l| l.vias.iter().any(|v| v.0 == key)) {
                if self.would_get_clearance(train, &leg, s_eoa, occupancy) {
                    self.stats.platform_switches += 1;
                    self.switch_way(train, leg);
                    Arc::make_mut(&mut train.chain[key.trip]).stops[at].alt_platforms = alts.clone();
                    let d = self.platform_message(train, key, alt);
                    self.emit(msg::TRAIN_PLATFORM, d);
                    train.platforms.retain(|p| p.0 != key);
                    train.platforms.push((key, alt.clone()));
                    return true;
                }
            }
        }
        train.chain[key.trip] = trip;
        false
    }

    /// ControlCenterTrip.updateDetour: a train that waits at a signal with a detour, on its way
    /// to a stop, takes that once it is free all the way to the platform.
    fn take_detour(&mut self, train: &mut Train, now: f64, occupancy: &Occupancy) {
        if self.data.detours.is_empty() || train.state != State::Running || now < train.detour_at {
            return;
        }
        let Some(waited) = Self::waited(train, now) else { return };
        let (s_eoa, to_stop) = (train.eoa - train.odo, train.target.unwrap_or(0.0));
        if !train.eoa_is_signal || s_eoa >= to_stop {
            return;
        }
        let along = self.signals_along(train, s_eoa - 0.5, to_stop);
        let name = |x: &(f64, usize, bool)| self.map.signals[x.1].name.as_deref();
        let Some(signal) = along.iter().find(|x| x.2 && x.0 <= s_eoa + 0.5 && self.ends_section_of(train, x.0, x.1)).and_then(name) else { return };
        let on_it = |d: &Detour| along.iter().any(|x| name(x) == Some(d.via[0].as_str()));
        let detours: Vec<Detour> = self.data.detours.iter().filter(|d| d.signal == signal && d.wait_time <= waited && !on_it(d)).cloned().collect();
        for detour in detours {
            train.detour_at = now + DETOUR_RETRY / 60.0;
            if let Some(leg) = self.detour_leg(train, &detour, s_eoa, occupancy) {
                self.stats.detours += 1;
                self.switch_way(train, leg);
                return;
            }
        }
    }

    /// The way over a detour from the end of authority to the platform the train runs to, if
    /// it is free (ControlCenterTrip._tryDetour).
    fn detour_leg(&mut self, train: &mut Train, detour: &Detour, s_eoa: f64, occupancy: &Occupancy) -> Option<Leg> {
        let old = train.leg.clone()?;
        let (mut at, mut via) = (self.pos_at(train, s_eoa)?, Vec::new());
        for marker in &detour.via {
            at = self.positions_of(marker).into_iter().find(|&pos| self.router.path(at, pos).is_some())?;
            via.push(at.0);
        }
        let station = train.stop_at(old.stop).station.clone();
        let spec = StopSpec { station, platform: Some(old.platform), alts: vec![], any_platform: true, via, direction: None, key: old.stop };
        let leg = self.plan_leg_to(train, &spec, false, None)?;
        if !spec.via.iter().all(|seg| leg.segments.contains(seg)) || self.common_way(train, &leg) < s_eoa - 0.01 {
            return None;
        }
        let route = std::mem::replace(&mut train.route, leg.segments.to_vec());
        let pieces = self.pieces_between(train, s_eoa, leg.length);
        let free = self.is_free(train, &pieces, occupancy) && self.lock_conflict(train.id, &pieces, &[]).is_none();
        let allowed = free && self.way_allowed(train, s_eoa, leg.length);
        train.route = route;
        allowed.then_some(leg)
    }

    /// InterlockingManager.isPathAllowed: each signal between two route distances has a route
    /// that fits the way, but the last one of the way.
    fn way_allowed(&self, train: &Train, a: f64, b: f64) -> bool {
        let along: Vec<usize> = self
            .signals_along(train, a - 0.5, b)
            .into_iter()
            .map(|x| x.1)
            .filter(|&i| self.map.signals[i].main || clearance::is_marker(self.map.signals[i].cls.as_deref()))
            .collect();
        let names: Vec<&str> = along.iter().map(|&i| self.map.signals[i].name.as_deref().unwrap_or("")).collect();
        let last = along.len().saturating_sub(1);
        (0..last).all(|k| !(k + 1..last).any(|j| self.ends_section(along[j])) || self.layout.clearance.allows(names[k], &names[k + 1..]))
    }

    /// How far a new way runs as the train's own one, m ahead.
    fn common_way(&self, train: &Train, leg: &Leg) -> f64 {
        let same = train.route.iter().zip(leg.segments.iter()).take_while(|(a, b)| a == b);
        same.map(|(a, _)| self.router.length(*a)).sum::<f64>() - train.front.1
    }

    /// Run over another way to the stop, or out of it while the train stands there.
    fn switch_way(&mut self, train: &mut Train, leg: Leg) {
        let to_stop = train.target.unwrap_or(0.0);
        self.drop_ahead(train, to_stop);
        // keep the authority already granted only if the new path starts the same way
        let s_eoa = train.eoa - train.odo;
        let prefix = self.common_way(train, &leg);
        if prefix < s_eoa {
            let odo = train.odo;
            train.reserved.retain(|p| p.3 <= odo + prefix);
            train.locks.retain(|l| l.1 <= odo + prefix);
            train.eoa = train.odo + prefix.max(0.0);
            train.eoa_is_signal = false;
        }
        train.take_path(&leg);
        if train.state == State::Dwell {
            train.next_leg = Some(leg);
        } else {
            train.leg = Some(leg);
        }
        self.recheck_routes(train, prefix.max(0.0));
    }

    /// Would the next block on this path from the end of authority get clearance now
    /// (ControlCenter.predictClearance)? Not if the path leaves the current one before.
    fn would_get_clearance(&mut self, train: &mut Train, leg: &Leg, s_eoa: f64, occupancy: &Occupancy) -> bool {
        if self.common_way(train, leg) < s_eoa - 0.01 {
            return false;
        }
        let ahead = std::mem::take(&mut train.ahead);
        let saved = (std::mem::replace(&mut train.route, leg.segments.to_vec()), train.target.replace(leg.length), train.waiting_for);
        let ok = (|| {
            let (s_end, _) = self.next_boundary(train, s_eoa);
            if s_end <= s_eoa + 0.5 {
                return false;
            }
            let plain: Vec<Piece> = self.pieces_along(train, s_eoa, s_end).iter().map(|&(s, lo, hi, _)| (s, lo, hi)).collect();
            if conflicts(&plain, occupancy, Some(train.id)).is_some() {
                return false;
            }
            let extra: Vec<Lock> = self.block_locks(train, s_eoa, s_end).into_iter().map(|l| l.0).collect();
            self.lock_conflict(train.id, &plain, &extra).is_none() && self.clearance_denied(train, s_eoa, s_end, &plain, occupancy).is_none()
        })();
        (train.route, train.target, train.waiting_for) = saved;
        train.ahead = ahead;
        ok
    }

    /// The path changed after `prefix` metres: routes beyond go, routes before that no
    /// longer fit the new path are set again with the fitting route.
    fn recheck_routes(&mut self, train: &mut Train, prefix: f64) {
        let mut redo: Vec<(RouteEntry, usize, usize)> = Vec::new();
        let map = self.map.clone();
        let routes = std::mem::take(&mut train.signal_routes);
        for e in routes {
            let keep = e.odo <= train.odo || {
                if e.odo - train.odo > prefix {
                    false
                } else {
                    let pos = train.route.iter().position(|&s| s == e.segment);
                    let sig = map.signal_index.get(&e.signal).copied();
                    let index = match (pos, sig) {
                        (Some(p), Some(si)) => {
                            self.match_route(si, &train.route[p..], Self::shunts_to(train, e.odo - train.odo)).map(|m| m.0)
                        }
                        _ => None,
                    };
                    if index == Some(e.route) {
                        true
                    } else {
                        if let (Some(index), Some(si)) = (index, sig) {
                            redo.push((e.clone(), index, si));
                        }
                        false
                    }
                }
            };
            if keep {
                train.signal_routes.push(e);
            } else {
                self.stats.routes_cancelled += 1;
                train.held.retain(|h| (h.signal_odo - e.odo).abs() > 0.5);
                self.notify_route_cancel(train, &e);
            }
        }
        self.physical_occupancy(train);
        for (e, index, si) in redo {
            self.switches.set_path(&map.signals[si].routes[index - 1].segments);
            self.hold_route(train, si, index, e.odo);
            let mut entry = RouteEntry {
                aspect: self.choose_aspect(train, si, index, e.odo, train.eoa - train.odo, &e.came_from),
                choose_at: self.choose_at(si),
                route: index,
                target: map.signals[si].routes[index - 1].target.clone().unwrap_or_default(),
                tt: self.timetable_limit(train, e.odo - train.odo),
                on_sight: self.on_sight(train, e.odo - train.odo, si),
                clear_at: self.chained_clear_at(train), // a new route section on the clients
                ..e
            };
            let i = train.route.iter().position(|&s| s == entry.segment).unwrap_or(0);
            let path = self.path_signals(train, i, map.signals[si].distance, train.eoa - train.odo);
            self.route_speed(&mut entry, si, &path);
            self.stats.routes_set += 1;
            self.notify_route_set(train, &entry);
            train.signal_routes.push(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use mp_proto::Data;
    use super::super::testing::{changed_city, city};
    use super::super::WAIT_SPEED;
    use crate::gamedata::GameData;
    use crate::mapdata::MapData;
    use crate::world::routing::Pos;

    /// A player's train that waits because its platform is taken runs to another one as an AI
    /// train does, and the clients are told which.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn players_get_another_platform_too() {
        let start = || city("Berlin", 7.0 * 60.0);
        let Some(mut tr) = start() else {
            println!("SKIP: no Berlin data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(0.25);
            tr.update(0.25);
        };
        let told = |tr: &mut Traffic| -> Vec<Data> { std::mem::take(&mut tr.events).into_iter().filter(|e| e.0 == msg::TRAIN_PLATFORM).map(|e| e.1).collect() };
        // an AI train: when it switches, and where to
        let mut found = None;
        for n in 0..(40 * 60 * 4) {
            let before = tr.stats.platform_switches;
            let waiting: Vec<(u16, State)> = tr.trains.values().filter(|t| t.blocked_since.is_some()).map(|t| (t.id, t.state)).collect();
            step(&mut tr);
            let messages = told(&mut tr);
            if tr.stats.platform_switches != before + 1 {
                continue;
            }
            for d in &messages {
                let id = d.int("trainId") as u16;
                let Some(&(_, state)) = waiting.iter().find(|w| w.0 == id) else { continue };
                let t = &tr.trains[&id];
                let leg = if state == State::Dwell { &t.next_leg } else { &t.leg }.clone().unwrap();
                let trip = &t.chain[leg.stop.trip];
                assert_eq!((d.str("platform"), d.str("tripKey")), (leg.platform.as_str(), trip.game_key().as_str()));
                let stop = &trip.stops[d.int("stopIndex") as usize - 1];
                assert!(stop.station == t.stop_at(leg.stop).station && stop.platform.as_ref() != Some(&leg.platform) && stop.alt_platforms.contains(&leg.platform));
                assert!(tr.platform_messages(t).iter().any(|m| m.str("platform") == leg.platform && m.int("stopIndex") == d.int("stopIndex")), "for a client that joins");
                found = Some((n, id, leg.platform));
                break;
            }
            if found.is_some() {
                break;
            }
        }
        println!("{found:?}");
        let (n, id, platform) = found.expect("no train switched");
        // the same again with a player who took the train over a little before
        let mut tr = start().unwrap();
        for _ in 0..n - 4 * 4 {
            step(&mut tr);
        }
        let t = tr.trains.get_mut(&id).unwrap();
        t.driver = Some(1);
        assert!(t.speed < WAIT_SPEED, "{}", t.speed);
        told(&mut tr);
        let mut messages = Vec::new();
        for _ in 0..(25 * 4) {
            step(&mut tr);
            messages.extend(told(&mut tr).into_iter().filter(|d| d.int("trainId") as u16 == id));
            if !messages.is_empty() {
                break;
            }
        }
        assert!(messages.iter().any(|d| d.str("platform") == platform), "train {id}: {messages:?}, not {platform}");
        let t = &tr.trains[&id];
        assert!(t.driver == Some(1) && t.leg.iter().chain(&t.next_leg).any(|l| l.platform == platform));
    }

    /// A train that waits at a signal because its regular track stays blocked takes the
    /// interlocking's detour after 10 s, if that is free: into Hermannplatz over the siding.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_take_a_detour_when_their_track_is_blocked() {
        for player in [false, true] {
            let Some(mut tr) = city("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 10.0 * 60.0) else {
                println!("SKIP: no data of Gesamt");
                return;
            };
            let step = |tr: &mut Traffic| {
                tr.clock.advance(0.25);
                tr.update(0.25);
            };
            let at_n1 = |tr: &Traffic, t: &Train| t.signal_routes.iter().find(|e| tr.map.signals[tr.map.signal_index[&e.signal]].name.as_deref() == Some("Hpo#N1")).cloned();
            let into = |t: &Train| t.state == State::Running && t.leg.as_ref().is_some_and(|l| l.platform == "1" && l.segments.contains(&99)) && t.stop().is_some_and(|s| s.station == "Hpo");
            let mut id = None;
            for _ in 0..(30 * 60 * 4) {
                step(&mut tr);
                id = tr.trains.values().find(|t| into(t) && at_n1(&tr, t).is_none()).map(|t| t.id);
                if id.is_some() {
                    break;
                }
            }
            let id = id.expect("a train into Hermannplatz");
            // trains that stand on the main track, and for the player's train in the siding too
            let block = |tr: &mut Traffic, id: u16, front: Pos| {
                let mut t = tr.pending.remove(tr.pending.len() - 1);
                (t.id, t.length, t.front, t.trail, t.route) = (id, 40.0, front, vec![front.0], vec![front.0]);
                (t.state, t.parked, t.driver) = (State::Dwell, true, Some(id));
                tr.trains.insert(id, t);
            };
            block(&mut tr, 9001, (87, 55.0));
            if player {
                block(&mut tr, 9002, (103, 45.0));
            }
            let mut stands = None;
            for _ in 0..(5 * 60 * 4) {
                step(&mut tr);
                let t = &tr.trains[&id];
                if t.blocked_since.is_some() && t.speed == 0.0 {
                    stands = t.blocked_since;
                    break;
                }
            }
            let since = stands.expect("it waits at the signal");
            assert!(at_n1(&tr, &tr.trains[&id]).is_none() && into(&tr.trains[&id]));
            if player {
                tr.trains.get_mut(&id).unwrap().driver = Some(5);
                for _ in 0..(60 * 4) {
                    step(&mut tr);
                }
                assert!(into(&tr.trains[&id]) && tr.stats.detours == 0, "the siding is not free");
                tr.trains.remove(&9002);
            }
            let free = if player { tr.clock.minutes } else { since + 10.0 / 60.0 };
            while tr.stats.detours == 0 {
                step(&mut tr);
                assert!(tr.clock.minutes < free + 10.0 / 60.0, "no detour");
            }
            let late = (tr.clock.minutes - free) * 60.0;
            println!("player {player}: detour {late:.1} s after it could");
            assert!((-0.01..=2.5).contains(&late), "{late} s");
            let t = &tr.trains[&id];
            let leg = t.leg.clone().unwrap();
            assert!(leg.platform == "1" && leg.segments.contains(&101) && !leg.segments.contains(&99) && t.route == *leg.segments);
            for _ in 0..(60 * 4) {
                step(&mut tr);
                if at_n1(&tr, &tr.trains[&id]).is_some() {
                    break;
                }
            }
            let e = at_n1(&tr, &tr.trains[&id]).expect("a route from the signal");
            let route = &tr.map.signals[tr.map.signal_index[&e.signal]].routes[e.route - 1];
            assert!(route.segments.contains(&101), "the route over the siding");
            for _ in 0..40 {
                step(&mut tr);
            }
            if player {
                // the train stands: its way and its route stay
                assert!(tr.trains[&id].eoa > e.odo + 100.0 && tr.stats.detours == 1);
                continue;
            }
            let mut ran = HashSet::new();
            for _ in 0..(4 * 60 * 4) {
                step(&mut tr);
                ran.insert(tr.trains[&id].front.0);
                assert!(tr.check_overlaps().iter().all(|p| p.0 != id && p.1 != id));
                if tr.trains[&id].state == State::Dwell {
                    break;
                }
            }
            let t = &tr.trains[&id];
            println!("{:?} at {}, over {ran:?}", t.state, t.stop().unwrap().station);
            assert!(t.state == State::Dwell && t.stop().unwrap().station == "Hpo" && t.front.0 == 54, "it arrives");
            assert!(ran.contains(&101) && !ran.contains(&99), "over the siding");
            assert_eq!(tr.stats.detours, 1);
        }
    }

    /// The route a train waits for leads to a stop it passes: that one's other platforms count
    /// (ControlCenterTrip.updateAlternativePlatform), and the clients are told.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn passed_stops_have_other_platforms_too() {
        // no map has such stops yet: the trains pass every stop on the way, on any platform
        let pass = |map: &mut MapData, data: &mut GameData| {
            for trip in data.timetables.values_mut().map(|t| Arc::get_mut(t).unwrap()) {
                let last = trip.stops.len().saturating_sub(1);
                for stop in trip.stops.iter_mut().take(last).skip(1).filter(|s| !s.turn_around) {
                    let Some(station) = map.stations.get(&stop.station) else { continue };
                    let others = station.platforms.iter().map(|p| p.number.clone()).filter(|p| Some(p) != stop.platform.as_ref());
                    stop.alt_platforms = others.collect();
                    stop.stop_at_station = false;
                    stop.wait_for_departure = false;
                }
            }
        };
        let Some(mut tr) = changed_city("Hamburg", 7.0 * 60.0, pass) else {
            println!("SKIP: no Hamburg data");
            return;
        };
        let mut switched = 0;
        for _ in 0..(5 * 60) {
            tr.clock.advance(1.0);
            tr.update(1.0);
            let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Running && !t.vias.is_empty()).map(|t| t.id).collect();
            for id in ids {
                let mut t = tr.trains.remove(&id).unwrap();
                let s_eoa = (t.eoa - t.odo).max(0.0);
                let next = t.vias.iter().find(|v| v.1 > t.odo + s_eoa).copied();
                let old = t.leg.clone().unwrap();
                let Some((key, _)) = next.filter(|n| old.vias.iter().any(|v| v.0 == n.0)) else {
                    tr.trains.insert(id, t);
                    continue;
                };
                let planned = t.stop_at(key).platform.clone();
                let others = t.stop_at(key).alt_platforms.clone();
                let at = t.chain[key.trip].real[key.real];
                let before = t.route.clone();
                // is the stop point of a platform on the train's way?
                let runs_over = |tr: &Traffic, t: &Train, platform: &str| {
                    let pos = tr.router.stop_candidates(&t.stop_at(key).station, &[platform.to_string()], Some(t.length));
                    pos.iter().any(|p| t.route.contains(&p.2 .0))
                };
                let as_planned = runs_over(&tr, &t, planned.as_ref().unwrap());
                let occupancy = tr.occupancy(Some(&t));
                tr.events.clear();
                if tr.other_platform_to_pass(&mut t, key, &old, s_eoa, &occupancy) {
                    let now = t.stop_at(key).platform.clone();
                    assert!(now != planned && others.contains(now.as_ref().unwrap()));
                    let leg = t.leg.as_ref().unwrap();
                    assert!(runs_over(&tr, &t, now.as_ref().unwrap()), "{} {planned:?} -> {now:?}", t.stop_at(key).station);
                    assert_eq!((leg.stop, &leg.platform, leg.direction), (old.stop, &old.platform, old.direction));
                    let told: Vec<&Data> = tr.events.iter().filter(|e| e.0 == msg::TRAIN_PLATFORM).map(|e| &e.1).collect();
                    assert!(told.len() == 1 && Some(told[0].str("platform")) == now.as_deref() && told[0].int("stopIndex") == at as i64 + 1);
                    // not where it was on its way over that platform already
                    switched += (as_planned && t.route != before) as usize;
                } else {
                    assert!(t.route == before && t.stop_at(key).platform == planned, "nothing changes otherwise");
                }
                tr.trains.insert(id, t);
            }
            if switched > 0 {
                break;
            }
        }
        println!("{switched} switched by {}, {} by themselves", tr.clock, tr.stats.platform_switches);
        assert!(switched > 0, "no train could switch");
    }
}
