//! How players drive: too fast, past red signals, from the cab at the wrong end. A warning
//! first, then it counts (`Offence::Fault`); the server removes who does it too often.
//!
//! Judged by what every player's game reports anyway. While its AI drives, nothing counts.

use super::conduct::Offence;
use super::train::Train;
use super::{Traffic, KMH};
use crate::mapdata::SegId;

// all times are real ones
const FAST_WARNING: f64 = 8.0; // s over the limit and the tolerance before a warning: the tail may still be under a lower limit
const FAST_FAULT: f64 = 15.0; // s until it counts, and again after as long
const WRONG_CAB_WARNING: f64 = 30.0; // m driven from the cab at the rear before a warning: back to a missed stop point is fine
const WRONG_CAB_FAULT: f64 = 100.0; // m until it counts
const WRONG_CAB_AGAIN: f64 = 200.0; // m until it counts again
const MOVING: f64 = 0.5; // m/s
const REPORT_OLD: f64 = 1.0; // s without a report: its speed says nothing any more
const PUT_BACK_WITHIN: f64 = 2.5; // s after it last drove a game puts a train back that passed a red signal (MP_Takeover.updatePutBack: 0.5)
const PUT_BACK_LEAST: f64 = 1.5; // m it is put back at once at least (MP_Puppets.PUT_BACK_MIN: 2, less what the last report missed)

/// What a player does wrong when driving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Speeding,
    RedSignal,
    WrongCab,
}

/// Where the driver of a player's train sits, as their game says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverCab {
    /// the AI in the player's game drives
    pub by_ai: bool,
    /// the cab in use looks towards the end its game counts the cars from; None: no cab in use
    pub faces_first: Option<bool>,
    /// the track at that end, looking out of the train; None: not known yet
    pub first_end: Option<SegId>,
}

/// What `watch_driving` keeps of a player.
#[derive(Debug, Clone, Default)]
pub(super) struct Driving {
    pub(super) cab: Option<DriverCab>,
    /// s since the last report
    quiet: f64,
    /// s over the limit, and whether that led to a warning
    fast: f64,
    fast_warned: bool,
    /// m driven from the wrong cab, how many of them are allowed, and whether there was a warning
    wrong: f64,
    wrong_limit: f64,
    wrong_warned: bool,
    /// s since it last drove on along its way; None: not since it drove another way
    drove: Option<f64>,
}

/// What a player's report did to the train (`update_player_train`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Step {
    /// it is where the train has no way
    pub(super) off: bool,
    /// m it got on
    pub(super) on: f64,
    /// m it was moved back at once, if that is back before a signal
    pub(super) back_before_signal: Option<f64>,
}

impl Traffic {
    /// Where the driver sits, before the report of the train's position.
    pub fn driver_sits(&mut self, train_id: u16, player_id: u16, cab: Option<DriverCab>) {
        if let Some(train) = self.trains.get_mut(&train_id).filter(|t| t.driver == Some(player_id)) {
            train.player.driving.cab = cab;
        }
    }

    /// Does the track look the way the train goes (true), or the other way? None: it is not on
    /// the train's way.
    pub(super) fn looks_ahead(&self, train: &Train, segment: SegId) -> Option<bool> {
        let on_way = |seg: SegId| train.route.contains(&seg) || train.trail.contains(&seg);
        if on_way(segment) {
            Some(true)
        } else {
            self.router.reverse(segment).is_some_and(on_way).then_some(false)
        }
    }

    /// Is the cab in use at the rear, for the way the train goes by its last report?
    fn from_the_rear(&self, train: &Train) -> bool {
        let Some(DriverCab { by_ai: false, faces_first: Some(faces_first), first_end: Some(first_end) }) = train.player.driving.cab else { return false };
        // the reported end is the one that leads, also when the train is driven backwards
        let ends = (train.player.report.and_then(|r| self.looks_ahead(train, r.segment)), self.looks_ahead(train, first_end));
        let (Some(goes), Some(first)) = ends else { return false };
        faces_first != (goes == first)
    }

    /// `step`: what the report did, None without a new one. `real`: s since the last call.
    pub(super) fn watch_driving(&mut self, train: &mut Train, step: Option<Step>, real: f64) {
        let mut d = std::mem::take(&mut train.player.driving);
        d.quiet = if step.is_some() { 0.0 } else { d.quiet + real };
        d.drove = d.drove.map(|s| s + real);
        let by_ai = d.cab.is_some_and(|c| c.by_ai);
        train.player.driving = d.clone();
        if !self.watch_driving || by_ai {
            train.player.driving = Driving { cab: d.cab, ..Default::default() };
            return;
        }
        let speed = train.player.report.map_or(0.0, |r| r.speed);
        let mut found: Vec<Offence> = Vec::new();

        if let Some(step) = step {
            // Its game puts a train back that passed a red signal: it stood for a moment only, and
            // is back at once. Who drives back has to stop first, and reports the other end.
            // Changing ends past the exit signal puts it back too, but after a long stand.
            let put_back = step.back_before_signal.is_some_and(|m| m >= PUT_BACK_LEAST);
            if put_back && d.drove.is_some_and(|s| s <= PUT_BACK_WITHIN) {
                found.push(Offence::Fault(Fault::RedSignal));
            }
            if step.off || step.back_before_signal.is_some() {
                d.drove = None;
            } else if step.on > 0.0 && speed > 0.0 {
                d.drove = Some(0.0);
            }
        }

        let known = d.quiet < REPORT_OLD && !step.is_some_and(|s| s.off);
        if known && self.speed_tolerance > 0.0 && speed > self.current_limit(train) + self.speed_tolerance * KMH {
            d.fast += real;
            if d.fast >= FAST_FAULT {
                d.fast -= FAST_FAULT;
                found.push(Offence::Fault(Fault::Speeding));
            } else if d.fast >= FAST_WARNING && !std::mem::replace(&mut d.fast_warned, true) {
                found.push(Offence::Warning(Fault::Speeding));
            }
        } else if known {
            (d.fast, d.fast_warned) = (0.0, false);
        }

        if known && speed > MOVING {
            if self.from_the_rear(train) {
                d.wrong += speed * real;
                let limit = if d.wrong_limit > 0.0 { d.wrong_limit } else { WRONG_CAB_FAULT };
                if d.wrong >= limit {
                    d.wrong_limit = limit + WRONG_CAB_AGAIN;
                    found.push(Offence::Fault(Fault::WrongCab));
                } else if d.wrong >= WRONG_CAB_WARNING && !std::mem::replace(&mut d.wrong_warned, true) {
                    found.push(Offence::Warning(Fault::WrongCab));
                }
            } else {
                (d.wrong, d.wrong_limit, d.wrong_warned) = (0.0, 0.0, false);
            }
        }

        let driver = train.driver.unwrap_or(0);
        self.offences.extend(found.into_iter().map(|what| (driver, train.id, what)));
        train.player.driving = d;
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::city;
    use super::super::train::State;
    use super::super::Pos;
    use super::*;

    fn step(tr: &mut Traffic) {
        tr.clock.advance(0.2);
        tr.update(0.2);
    }

    /// Trains that players took over at a stop and may drive on from, on their way already.
    fn drivers(tr: &mut Traffic) -> Vec<(u16, u16)> {
        (tr.idle_takeover, tr.slow_take_back) = (0.0, 0.0);
        for _ in 0..600 {
            step(tr);
        }
        let ids: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Dwell && !t.is_hidden() && !t.turn_pending && t.has_way_on()).map(|t| t.id).collect();
        ids.into_iter().zip(1..).filter(|&(id, player)| tr.take_over(id, player).0).collect()
    }

    /// The place `ds` metres further along the train's way, and the track at its rear, looking out.
    fn places(tr: &Traffic, id: u16, ds: f64) -> (Pos, SegId) {
        let t = &tr.trains[&id];
        (tr.pos_at(t, ds).unwrap_or(t.front), tr.rear_end(t).unwrap().0)
    }

    fn faults(tr: &mut Traffic) -> Vec<(u16, Offence)> {
        std::mem::take(&mut tr.offences).into_iter().map(|(_, id, what)| (id, what)).collect()
    }

    /// Drives by signals, stops and limits as the server's AI would, and reports it: never a fault,
    /// from either end of the composition. The same from the wrong cab counts.
    fn only_the_wrong_cab_counts(name: &str) {
        let Some(mut tr) = city(name, 7.0 * 60.0) else {
            println!("SKIP: no {name} data");
            return;
        };
        let drivers = drivers(&mut tr);
        assert!(drivers.len() >= 4, "{name}: {} drivers", drivers.len());
        // the cars are counted from the front or the rear; the AI of the game sits anywhere
        let cab = |n: u16, first_end| match n % 4 {
            0 => DriverCab { by_ai: false, faces_first: Some(true), first_end },
            1 => DriverCab { by_ai: false, faces_first: Some(false), first_end },
            2 => DriverCab { by_ai: false, faces_first: Some(false), first_end },
            _ => DriverCab { by_ai: true, faces_first: Some(false), first_end },
        };
        let (mut seen, mut far) = (Vec::new(), std::collections::HashMap::<u16, f64>::new());
        for _ in 0..(6 * 60 * 5) {
            for &(id, n) in &drivers {
                let Some(t) = tr.trains.get(&id).filter(|t| t.driver.is_some() && t.state != State::Done) else { continue };
                let speed = if t.state == State::Running { tr.allowed_speed(t, 0.2).0.min(t.speed + 0.2) } else { 0.0 };
                let doors = t.stands_open();
                let (at, rear) = places(&tr, id, speed * 0.2);
                let first_end = if n % 4 == 1 { rear } else { at.0 };
                *far.entry(n % 4).or_default() += speed * 0.2;
                tr.driver_sits(id, n, Some(cab(n, Some(first_end))));
                tr.player_report(id, n, at.0, at.1, speed, doors);
            }
            step(&mut tr);
            seen.extend(faults(&mut tr));
        }
        println!("{name}: {} drivers, metres {far:?}, {} warnings and faults", drivers.len(), seen.len());
        assert!((0..4).all(|k| far[&k] > 500.0), "{name}: {far:?}");
        for (id, what) in &seen {
            let n = drivers.iter().find(|d| d.0 == *id).unwrap().1;
            assert!(n % 4 == 2 && matches!(what, Offence::Warning(Fault::WrongCab) | Offence::Fault(Fault::WrongCab)), "{name}: train {id}, driver {n}: {what:?}");
        }
        let first: Vec<Offence> = seen.iter().filter(|s| s.0 == seen[0].0).map(|s| s.1).take(2).collect();
        assert_eq!(first, [Offence::Warning(Fault::WrongCab), Offence::Fault(Fault::WrongCab)], "{name}");
    }

    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn the_wrong_cab_in_berlin() {
        only_the_wrong_cab_counts("Berlin");
    }

    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn the_wrong_cab_in_hamburg() {
        only_the_wrong_cab_counts("Hamburg");
    }

    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn the_wrong_cab_in_gesamt() {
        only_the_wrong_cab_counts("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil");
    }

    /// Too fast for long: a warning, then it counts, again and again. Within the tolerance, or with
    /// the AI in the player's game, it doesn't.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn speeding() {
        let Some(mut tr) = city("Berlin", 7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let (id, player) = drivers(&mut tr)[0];
        // (at the same place, only the speed counts)
        let run = |tr: &mut Traffic, over: f64, by_ai: bool, seconds: f64| {
            let mut seen = Vec::new();
            for n in 0..(seconds * 5.0) as usize {
                let t = &tr.trains[&id];
                let (at, speed) = (t.front, tr.current_limit(t) + over * KMH);
                tr.driver_sits(id, player, Some(DriverCab { by_ai, faces_first: None, first_end: None }));
                tr.player_report(id, player, at.0, at.1, speed, false);
                step(tr);
                seen.extend(faults(tr).into_iter().map(|(_, what)| (what, (n + 1) as f64 / 5.0)));
            }
            seen
        };
        assert!(run(&mut tr, 9.0, false, 60.0).is_empty(), "within the tolerance");
        assert!(run(&mut tr, 30.0, true, 60.0).is_empty(), "the AI drives");
        assert!(run(&mut tr, 30.0, false, 7.0).is_empty() && run(&mut tr, 0.0, false, 1.0).is_empty(), "braked in time");
        let seen = run(&mut tr, 11.0, false, 50.0);
        assert_eq!(seen.iter().map(|s| s.0).collect::<Vec<_>>(), [Offence::Warning(Fault::Speeding), Offence::Fault(Fault::Speeding), Offence::Fault(Fault::Speeding), Offence::Fault(Fault::Speeding)]);
        for ((_, at), expected) in seen.iter().zip([FAST_WARNING, FAST_FAULT, 2.0 * FAST_FAULT, 3.0 * FAST_FAULT]) {
            assert!((at - expected).abs() < 0.5, "{seen:?}");
        }
        // its last report was too fast, and then nothing more comes
        run(&mut tr, 0.0, false, 1.0);
        run(&mut tr, 30.0, false, 1.0);
        for _ in 0..300 {
            step(&mut tr);
        }
        assert!(faults(&mut tr).is_empty(), "no reports, no offence");
        tr.speed_tolerance = 0.0;
        assert!(run(&mut tr, 50.0, false, 60.0).is_empty(), "any speed is fine");
        (tr.speed_tolerance, tr.watch_driving) = (10.0, false);
        assert!(run(&mut tr, 50.0, false, 60.0).is_empty(), "switched off");
    }

    /// A game that puts its train back before a red signal shows that it was passed. A driver who
    /// comes a little past it and drives back after a stop, or changes ends there, does nothing wrong.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn passed_red_signals() {
        let Some(mut tr) = city("Berlin", 7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let drivers = drivers(&mut tr);
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Then {
            PutBack,
            DrivesBack,
        }
        let mut waiting: std::collections::HashMap<u16, (f64, Then, usize)> = std::collections::HashMap::new();
        let (mut put_back, mut drove_back, mut seen) = (Vec::new(), Vec::new(), Vec::new());
        let mut tried = 0;
        for _ in 0..(8 * 60 * 5) {
            for &(id, n) in &drivers {
                let Some(t) = tr.trains.get(&id).filter(|t| t.driver.is_some()) else { continue };
                let (front, room) = (t.front, t.eoa - t.odo);
                if let Some((back, then, since)) = waiting.get_mut(&id) {
                    *since += 1;
                    // the screen gets dark for 0.5 s; a driver takes longer
                    let ticks = if *then == Then::PutBack { 3 } else { 25 };
                    if *since == ticks {
                        let mut left = *back;
                        let place = tr.router.tail_of(front, &t.trail, t.length).into_iter().find_map(|(seg, lo, hi)| {
                            left -= hi - lo;
                            (left <= 0.0).then_some((seg, lo - left))
                        });
                        let at = place.unwrap();
                        let list = if *then == Then::PutBack { &mut put_back } else { &mut drove_back };
                        list.push(id);
                        tr.player_report(id, n, at.0, at.1, 0.0, false);
                    } else {
                        tr.player_report(id, n, front.0, front.1, 0.0, false);
                    }
                    if *since > ticks + 10 {
                        waiting.remove(&id); // on again, maybe past the same signal
                    }
                    continue;
                }
                // every third one stands in the way of the others
                if n % 3 == 0 || t.state != State::Running || t.target.is_some_and(|x| x < 12.0) {
                    let doors = t.stands_open();
                    tr.player_report(id, n, front.0, front.1, 0.0, doors);
                    continue;
                }
                let red = t.eoa_is_signal && room <= 2.0;
                let Some(at) = tr.pos_at(t, if red { room + 1.6 } else { 2.0 }) else { continue };
                tr.player_report(id, n, at.0, at.1, 10.0, false);
                if red {
                    tried += 1;
                    waiting.insert(id, (5.0, if tried % 2 == 0 { Then::PutBack } else { Then::DrivesBack }, 0));
                }
            }
            step(&mut tr);
            seen.extend(faults(&mut tr));
        }
        let mut red: Vec<u16> = seen.iter().filter(|s| s.1 == Offence::Fault(Fault::RedSignal)).map(|s| s.0).collect();
        println!("{} put back, {} drove back, {red:?}", put_back.len(), drove_back.len());
        red.sort();
        put_back.sort();
        assert!(put_back.len() >= 4 && drove_back.len() >= 4, "{put_back:?} {drove_back:?}");
        assert_eq!(red, put_back, "every train put back, once, and no other");
    }
}
