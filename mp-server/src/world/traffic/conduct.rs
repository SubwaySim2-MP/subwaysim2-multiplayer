//! Players who hold up others: standing too long, driving where the train has no way. (How they
//! drive: driving.rs.)

use mp_proto::{msg, Data};

use super::driving::Fault;
use super::train::{State, Train};
use super::{Traffic, DEPARTURE_SIGNAL_RANGE, PLAYER_STOP_TOLERANCE, TURN_ACTIVATE, TURN_DEACTIVATE, WALK_SPEED};

const IDLE_WARNING: f64 = 60.0; // s before that its driver is warned
const IDLE_PROGRESS: f64 = 100.0; // m a train has to get on for its driver not to count as idle: creeping is no driving
const IDLE_SPEED: f64 = 1.0; // m/s: at this speed the time stands still until it has got that far
const TURN_TIME: f64 = 120.0; // s (real time) a player has for changing ends besides the walk, before standing counts
const FAIR_SHARE: f64 = 0.5; // of the speed limit a player drives on average, with starting and braking: slower loses time
const FAIR_LEAST: f64 = 2.0; // m/s: at least
const SLOW_WARNING: f64 = 0.6; // of the time a player may lose: a warning
const STRAY_DISTANCE: f64 = 50.0; // m a player may drive where the train has no way before a warning

/// What a player does with a train that holds up others, or drives it badly (`Traffic::offences`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offence {
    /// stood too long: the player's game was told to let its AI drive
    Idle,
    /// the train still doesn't get on: the server should take it back
    Stalled,
    /// drives where the train has no way: a warning
    Astray,
    /// still does: the server should take it back
    Lost,
    /// drives so slowly that the train is late: a warning
    Slow,
    /// still does: the server should take it back
    TooSlow,
    /// drives badly: a warning
    Warning(Fault),
    /// still does, or passed a red signal: it counts
    Fault(Fault),
}

impl Traffic {
    /// A player's game says the train is where it has no way (`off`; it drove `metres` since the
    /// last tick): a warning, then the server takes it back. The others see it stand where it
    /// was, and its routes would block the line for good.
    pub(super) fn watch_stray(&mut self, train: &mut Train, off: bool, metres: f64, real: f64) {
        let limit = self.wrong_way_take_back;
        if limit <= 0.0 || train.player.report_new && !off {
            (train.player.stray, train.player.stray_for) = (0.0, None);
            return;
        }
        if let Some(s) = train.player.stray_for {
            train.player.stray_for = Some(s + real);
            if s < limit && s + real >= limit {
                self.offences.push((train.driver.unwrap_or(0), train.id, Offence::Lost));
            }
        } else if off {
            train.player.stray += metres;
            if train.player.stray >= STRAY_DISTANCE {
                train.player.stray_for = Some(0.0);
                self.offences.push((train.driver.unwrap_or(0), train.id, Offence::Astray));
            }
        }
    }

    /// Is it time to route a player's train the other way? At once, unless it stopped short: then
    /// it has a moment to move up, before the way out is given. If it stands past the signal it
    /// leaves by, or far from its stop point (in a long siding, where it may only wait at a signal),
    /// not before its player changes ends or it is due.
    pub(super) fn player_turns(&self, train: &Train, now: f64) -> bool {
        // (at the last stop of a trip the next one starts first, and has its own departure)
        let due = train.stop_index + 1 < train.n_real() && now >= train.depart_at.max(train.ready_at);
        if train.cab_rear_leads != train.rear_leads || due {
            return true;
        }
        let short = train.stop_odo - train.odo;
        if short > PLAYER_STOP_TOLERANCE || self.exit_passed(train, short).is_some() {
            return false;
        }
        (now - train.stopped_since.unwrap_or(now)) * 60.0 >= TURN_DEACTIVATE || !self.rear_past_signal(train, PLAYER_STOP_TOLERANCE)
    }

    /// May a player's train drive on: its departure time is past, and the signals let it go to
    /// its next stop or at least as far as the game looks for one at a departure?
    fn may_go(&self, train: &Train, now: f64) -> bool {
        if train.state != State::Running {
            return false;
        }
        if train.exit_behind.is_some() {
            return true; // only its player keeps it from getting its way out
        }
        let shown = train.signal_routes.iter().filter(|e| e.odo > train.odo && now < e.clear_at).map(|e| e.odo);
        let room = shown.fold(train.eoa, f64::min) - train.odo;
        room > DEPARTURE_SIGNAL_RANGE || train.target.is_some_and(|t| t > PLAYER_STOP_TOLERANCE && room >= t - 0.5)
    }

    /// A player who drives, but far too slowly (`watch_idle` only sees who hardly moves). What counts is
    /// the time lost while the signals are clear and the train is late; driving well makes up for
    /// it. A delay it had before, and waiting for others, are not its driver's.
    pub(super) fn watch_slow(&mut self, train: &mut Train, real: f64, now: f64) {
        let metres = (train.odo - train.player.lost_odo).max(0.0);
        train.player.lost_odo = train.player.lost_odo.max(train.odo); // back and forth is no way
        let by_ai = train.player.relieved.is_some() || train.player.driving.cab.is_some_and(|c| c.by_ai);
        if self.slow_take_back <= 0.0 || train.stop_index < train.n_real() && now <= train.stop_departure(train.stop_key()) {
            (train.player.lost, train.player.lost_warned) = (0.0, false);
            return;
        }
        if by_ai || train.player.turning.is_some() || train.player.stray_for.is_some() {
            return;
        }
        let may_go = if self.may_go(train, now) { real } else { 0.0 };
        let fair = (self.current_limit(train) * FAIR_SHARE).max(FAIR_LEAST);
        let before = train.player.lost;
        let lost = (before + may_go - metres / fair).max(0.0);
        train.player.lost = lost;
        let limit = self.slow_take_back;
        if lost == 0.0 {
            train.player.lost_warned = false;
        }
        let what = if before < limit && lost >= limit {
            Offence::TooSlow
        } else if lost >= limit * SLOW_WARNING && !std::mem::replace(&mut train.player.lost_warned, true) {
            Offence::Slow
        } else {
            return;
        };
        self.offences.push((train.driver.unwrap_or(0), train.id, what));
    }

    /// A player whose train doesn't get on although it may go: first a warning, then the
    /// player's game lets its AI drive. If that doesn't help either, the server should take the
    /// train back. Creeping is no way out: the time starts anew only IDLE_PROGRESS further on.
    ///
    /// Who changes ends has the time for the walk first, and all of the time again once in the
    /// other cab. That counts once for every time the train turns, not for each change of cabs.
    pub(super) fn watch_idle(&mut self, train: &mut Train, dt: f64, now: f64) {
        let (limit, timescale) = (self.idle_takeover, self.clock.timescale);
        if limit <= 0.0 || timescale <= 0.0 {
            train.player.start_idle(train.odo);
            return;
        }
        let real = dt / timescale;
        let walk = train.length / WALK_SPEED;
        if let Some(s) = train.player.turning {
            if train.cab_rear_leads == train.rear_leads {
                train.player.turning = None;
                train.player.start_idle(train.odo);
            } else if s < TURN_TIME + walk {
                train.player.turning = Some(s + real);
                train.player.start_idle(train.odo);
                return;
            }
        }
        if !self.may_go(train, now) || train.odo >= train.player.idle_odo + IDLE_PROGRESS {
            train.player.start_idle(train.odo);
            return;
        }
        train.player.idle_odo = train.player.idle_odo.min(train.odo); // put back
        let moved = train.odo - std::mem::replace(&mut train.player.idle_seen, train.odo);
        if moved >= IDLE_SPEED * real {
            return; // on its way: neither longer nor from the start again
        }
        let driver = train.driver.unwrap_or(0);
        if let Some(s) = train.player.relieved {
            // the AI changes ends too, if it has to
            let grace = self.idle_take_back + if train.cab_rear_leads != train.rear_leads { walk + TURN_DEACTIVATE + TURN_ACTIVATE } else { 0.0 };
            train.player.relieved = Some(s + real);
            if self.idle_take_back > 0.0 && s < grace && s + real >= grace {
                self.offences.push((driver, train.id, Offence::Stalled));
            }
            return;
        }
        let before = train.player.idle;
        train.player.idle += real;
        let warn_at = limit - IDLE_WARNING.min(limit / 2.0);
        let left = if train.player.idle >= limit {
            train.player.relieved = Some(0.0);
            self.stats.player_idle += 1;
            self.offences.push((driver, train.id, Offence::Idle));
            0.0
        } else if before < warn_at && train.player.idle >= warn_at {
            limit - warn_at
        } else {
            return;
        };
        let message = Data::new().with("trainId", train.id).with("seconds", left.round() as i64);
        self.notices.push((driver, msg::PLAYER_IDLE, message));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use super::super::testing::{berlin, city};
    use super::super::train::Doors;
    use super::super::{IDLE_GRACE, IDLE_TAKEOVER};

    /// Who crawls along at 5 km/h is no idle player, but holds up everybody: warned, then the
    /// train is taken back. Driving well, being on time, waiting at signals and the AI in the
    /// player's game never count.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn slow_drivers_lose_the_train() {
        for name in ["Berlin", "Hamburg", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(mut tr) = city(name, 7.0 * 60.0) else {
                println!("SKIP: no {name} data");
                continue;
            };
            let step = |tr: &mut Traffic| {
                tr.clock.advance(0.5);
                tr.update(0.5);
            };
            for _ in 0..240 {
                step(&mut tr);
            }
            let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && !t.is_hidden() && !t.turn_pending && t.has_way_on()).map(|t| t.id).collect();
            let drivers: Vec<(u16, u16)> = ids.into_iter().zip(1..).filter(|&(id, player)| tr.take_over(id, player).0).collect();
            assert!(drivers.len() >= 4, "{name}: {}", drivers.len());
            let mut seen: HashMap<u16, Vec<(Offence, f64)>> = HashMap::new();
            let start = tr.clock.minutes;
            for _ in 0..(25 * 60 * 2) {
                for &(id, n) in &drivers {
                    let Some(t) = tr.trains.get(&id).filter(|t| t.driver.is_some() && t.state != State::Done) else { continue };
                    // every second one crawls, the others drive as the AI would, some 20 s late from each stop
                    let most = if n % 2 == 0 { 5.0 / 3.6 } else { f64::INFINITY };
                    let speed = if t.state == State::Running { tr.allowed_speed(t, 0.5).0.min(t.speed + 0.4).min(most) } else { 0.0 };
                    let at = tr.pos_at(t, speed * 0.5).unwrap_or(t.front);
                    let doors = t.stands_open();
                    tr.player_report(id, n, at.0, at.1, speed, doors);
                }
                step(&mut tr);
                for (_, id, what) in std::mem::take(&mut tr.offences) {
                    if matches!(what, Offence::Slow | Offence::TooSlow) {
                        seen.entry(id).or_default().push((what, tr.clock.minutes - start));
                        if what == Offence::TooSlow {
                            tr.hand_back(id, None);
                        }
                    }
                }
            }
            println!("{name}: {} drivers, {seen:?}", drivers.len());
            let crawling: Vec<u16> = drivers.iter().filter(|d| d.1 % 2 == 0).map(|d| d.0).collect();
            assert!(seen.keys().all(|id| crawling.contains(id)), "{name}: a good driver");
            assert!(seen.values().filter(|s| s.len() == 2 && s[0].0 == Offence::Slow && s[1].0 == Offence::TooSlow).count() >= 1, "{name}");
        }
    }

    /// Closing the doors, changing ends, the next trip from the same platform and the place
    /// before a red signal are as the game's AI has them.
    /// A player who doesn't drive on with a clear signal is warned, then the AI is to drive.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn idle_players_are_relieved() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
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
        assert_eq!(tr.idle_takeover, IDLE_TAKEOVER);
        tr.idle_takeover = 100.0;
        let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && t.doors == Doors::Open && !t.is_hidden()).map(|t| t.id).collect();
        let drivers: Vec<(u16, u16)> = ids.iter().zip(1..).filter(|&(&id, player)| tr.take_over(id, player).0).map(|(&id, p)| (id, p)).collect();
        assert!(drivers.len() > 5, "{} trains taken over", drivers.len());
        let mut free: HashMap<u16, f64> = HashMap::new(); // s each may have gone for
        let (mut warned, mut relieved) = (HashMap::new(), HashMap::new());
        for _ in 0..1200 {
            for &(id, player) in &drivers {
                if let Some(t) = tr.trains.get(&id) {
                    let (front, open) = (t.front, t.doors == Doors::Open);
                    tr.player_report(id, player, front.0, front.1, 0.0, open);
                }
            }
            step(&mut tr);
            let now = tr.clock.minutes;
            for (player, t, d) in std::mem::take(&mut tr.notices) {
                assert_eq!(t, msg::PLAYER_IDLE);
                let id = d.int("trainId") as u16;
                assert!(drivers.contains(&(id, player)), "sent to its driver");
                let times = if d.int("seconds") == 0 { &mut relieved } else { &mut warned };
                times.entry(id).or_insert((free.get(&id).copied().unwrap_or(0.0), d.int("seconds")));
            }
            for &(id, _) in &drivers {
                if let Some(t) = tr.trains.get(&id) {
                    let s = free.entry(id).or_insert(0.0);
                    *s = if tr.may_go(t, now) { *s + 0.5 } else { 0.0 };
                    assert!(t.state == State::Running || *s == 0.0, "not before its departure");
                }
            }
        }
        assert!(relieved.len() > 3, "{} of {} drivers relieved", relieved.len(), drivers.len());
        for (id, (s, _)) in &relieved {
            assert!((99.0..=101.0).contains(s), "train {id}: the AI drives after {s} s");
            let (s, left) = warned[id];
            assert!((49.0..=51.0).contains(&s) && left == 50, "train {id}: warned after {s} s, {left} s left");
        }

        // a server can do without
        tr.idle_takeover = 0.0;
        for _ in 0..600 {
            step(&mut tr);
        }
        assert!(tr.notices.is_empty(), "switched off");
    }

    /// Creeping doesn't count as driving on, and a train that doesn't get on with the AI either
    /// is to be taken back.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn creeping_players_lose_their_train() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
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
        tr.idle_takeover = 100.0;
        let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && t.doors == Doors::Open && !t.is_hidden()).map(|t| t.id).collect();
        let drivers: Vec<(u16, u16)> = ids.into_iter().zip(1..).filter(|&(id, player)| tr.take_over(id, player).0).collect();
        let mut seen: HashMap<u16, Vec<(Offence, f64)>> = HashMap::new();
        for round in 0..1200 {
            for &(id, player) in &drivers {
                let Some(t) = tr.trains.get(&id).filter(|t| t.driver.is_some()) else { continue };
                // 0.2 m/s where it may go
                let creep = if tr.may_go(t, tr.clock.minutes) { 0.1 } else { 0.0 };
                let (at, open) = ((t.front.0, t.front.1 + creep), t.doors == Doors::Open);
                if at.1 < tr.router.length(at.0) {
                    tr.player_report(id, player, at.0, at.1, creep * 2.0, open);
                }
            }
            step(&mut tr);
            for (player, id, what) in std::mem::take(&mut tr.offences) {
                assert!(drivers.contains(&(id, player)));
                seen.entry(id).or_default().push((what, f64::from(round) * 0.5));
                if what == Offence::Stalled {
                    assert!(tr.hand_back(id, Some(player)));
                }
            }
        }
        let taken: Vec<_> = seen.values().filter(|v| v.len() == 2).collect();
        assert!(taken.len() > 3, "{} of {} trains taken back", taken.len(), drivers.len());
        for v in taken {
            assert!(v[0].0 == Offence::Idle && v[1].0 == Offence::Stalled, "{v:?}");
            let grace = v[1].1 - v[0].1;
            assert!((IDLE_GRACE - 1.0..IDLE_GRACE + 1.0).contains(&grace), "taken back {grace} s after the AI was to drive");
        }
    }

    /// Who changes ends isn't hurried: the walk doesn't count, and in the other cab the time
    /// starts anew. But not for good.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn changing_ends_is_not_idling() {
        for changes in [true, false] {
            let Some(mut tr) = city("Hamburg", 7.0 * 60.0) else {
                println!("SKIP: no Hamburg data");
                return;
            };
            let step = |tr: &mut Traffic| {
                tr.clock.advance(0.5);
                tr.update(0.5);
            };
            let mut found = None;
            for _ in 0..(40 * 60 * 2) {
                step(&mut tr);
                found = tr.trains.values().find(|t| t.state == State::Dwell && t.turn_pending && !t.is_hidden() && !tr.rear_past_signal(t, 30.0)).map(|t| t.id);
                if found.is_some() {
                    break;
                }
            }
            let id = found.expect("a train that turns");
            assert!(tr.take_over(id, 7).0);
            let old_cab = tr.trains[&id].front;
            let mut may_go = 0.0; // s
            let mut in_new_cab = None;
            let mut first = None;
            for round in 0..(40 * 60 * 2) {
                let t = tr.trains.get_mut(&id).unwrap();
                t.depart_at = t.depart_at.min(tr.clock.minutes); // late already
                let walk = t.length / WALK_SPEED;
                if changes && may_go >= walk + 100.0 && in_new_cab.is_none() {
                    in_new_cab = Some(may_go);
                }
                let at = if in_new_cab.is_some() { t.front } else { old_cab };
                tr.player_report(id, 7, at.0, at.1, 0.0, false);
                step(&mut tr);
                let t = &tr.trains[&id];
                if tr.may_go(t, tr.clock.minutes) {
                    may_go += 0.5;
                } else {
                    assert!(may_go == 0.0 || round < 100, "the way stays free");
                }
                if let Some((_, _, d)) = tr.notices.pop() {
                    first = Some((may_go, d.int("seconds"), walk));
                    break;
                }
            }
            let (after, left, walk) = first.expect("warned in the end");
            assert_eq!(left, 60);
            let expected = in_new_cab.unwrap_or(TURN_TIME + walk) + IDLE_TAKEOVER - IDLE_WARNING;
            println!("changes {changes}: warned after {after} s, walk {walk:.0} s");
            // the turn began a little before it could go
            assert!((expected - 45.0..=expected + 2.0).contains(&after), "warned after {after} s, expected {expected}");
            assert!(!changes || after >= expected - 2.0, "all of the time again in the other cab");
        }
    }

    /// A player who drives where the train has no way is warned, and loses it unless they come back.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_off_their_way_are_taken_back() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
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
        let id = tr.trains.values().find(|t| t.state == State::Dwell && !t.is_hidden() && !t.turn_pending && t.has_way_on()).unwrap().id;
        assert!(tr.take_over(id, 7).0);
        let odo = tr.trains[&id].odo;
        let wrong = |tr: &Traffic| {
            // the wrong way, as if from the other cab
            let (seg, d) = tr.rear_end(&tr.trains[&id]).unwrap();
            (seg, d)
        };
        // standing in the other cab, or a few metres, is no harm
        let at = wrong(&tr);
        for _ in 0..400 {
            tr.player_report(id, 7, at.0, at.1, 0.0, false);
            step(&mut tr);
        }
        let mut what = Vec::new();
        let mut run = |tr: &mut Traffic, rounds: usize, back: bool| {
            for n in 0..rounds {
                let t = &tr.trains[&id];
                let front = t.front;
                if back {
                    tr.player_report(id, 7, front.0, front.1, 0.0, false);
                } else {
                    tr.player_report(id, 7, at.0, at.1, 10.0, false);
                    assert!(!tr.is_near_route(id, at.0, at.1), "not passed on to the others");
                }
                step(tr);
                what.extend(std::mem::take(&mut tr.offences).into_iter().filter(|o| matches!(o.2, Offence::Astray | Offence::Lost)).map(|o| (o.2, n)));
            }
            std::mem::take(&mut what)
        };
        assert_eq!(run(&mut tr, 60, false), vec![(Offence::Astray, 9)], "after 50 m at 10 m/s");
        assert!(run(&mut tr, 200, true).is_empty(), "came back");
        let again = run(&mut tr, 200, false);
        assert_eq!(again, vec![(Offence::Astray, 9), (Offence::Lost, 129)], "a minute later");
        assert!(tr.trains[&id].odo >= odo - 0.01 && tr.trains[&id].speed == 0.0, "for the others it stands");
        assert!(run(&mut tr, 200, true).is_empty(), "came back once more");
        tr.wrong_way_take_back = 0.0;
        assert!(run(&mut tr, 300, false).is_empty(), "switched off");
        assert!(tr.hand_back(id, Some(7)));
    }
}
