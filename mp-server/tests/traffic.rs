//! The AI traffic on the real map exports and game data (data/, or where the game
//! writes them; skipped without):
//!   * take-over: a scripted player takes over a train at a stop and drives it the way
//!     the game client reports it; the server keeps it in its dispatcher; hand-back
//!   * departures, routes and speed limits: routes out of a station are set before
//!     departure, routes reach the clients early, no train passes a signal before the
//!     routing time, a train's routes clear one after the other (as the game sets them),
//!     nobody leaves a stop early, no train faster than its limits
//!   * turning at a platform: the doors stay open from the arrival to the departure of the
//!     next trip; service runs never open them
//!   * the signal check (signalcheck.rs): every signal on the way of every run clears for a
//!     driver, and the check notices one that doesn't
//!
//!   cargo test -p mp-server --test traffic -- --nocapture       (--release: much faster)

use std::path::PathBuf;
use std::sync::Arc;

use mp_proto::msg;
use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::world::clock::WorldClock;
use mp_server::world::signalcheck::{check_map, Kind, Report};
use mp_server::world::traffic::{Doors, State, Traffic, SIGNAL_MARGIN};
use mp_server::{dates, maps};

fn data_dir() -> PathBuf {
    assert!(!cfg!(no_map_data), "needs map data: mark the test with cfg_attr(no_map_data, ignore)");
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data")
}

/// Map names with both a map export and game data.
fn maps_with_data() -> Vec<String> {
    let dir = data_dir();
    maps::available(&dir).into_iter().filter(|i| maps::find_export(&i.name, &dir).is_some()).map(|i| i.name).collect()
}

fn traffic(name: &str, date: &str, minute: f64) -> Option<Traffic> {
    let dir = data_dir();
    let map = MapData::load(&maps::find_export(name, &dir)?).unwrap();
    let mut data = GameData::load(&maps::find_data(name, &dir)?).unwrap();
    let off_map = data.mark_off_map(&map);
    let clock = WorldClock::new(dates::parse_iso(date).unwrap(), minute, 1.0);
    Some(Traffic::new(Arc::new(map), Arc::new(data), clock, 3, 1, off_map))
}

fn step(tr: &mut Traffic, dt: f64) {
    tr.clock.advance(dt);
    tr.update(dt);
}

/// Drives a train along the server's route by signals and stop points only, reporting it
/// as the game client does (PLAYER_TRAIN).
struct Driver {
    id: u16,
    v: f64,
    doors: bool,
    door_timer: f64,
}

impl Driver {
    fn step(&mut self, t: &mut Traffic, dt: f64) {
        let tr = &t.trains[&self.id];
        // where the server lets us go: end of authority (signals) and the stop point
        let mut limit = tr.eoa - tr.odo - if tr.eoa_is_signal { SIGNAL_MARGIN } else { 0.0 };
        if tr.state == State::Running {
            if let Some(target) = tr.target {
                limit = limit.min(target);
            }
        } else {
            limit = 0.0;
        }
        // doors at a stop: open on arrival, close at departure (when the route is there)
        if tr.state == State::Dwell && self.v == 0.0 && !self.doors && self.door_timer == 0.0 {
            self.doors = true;
            self.door_timer = 1.0;
        }
        if tr.state == State::Running && self.doors {
            self.doors = false;
            self.door_timer = 0.0;
            limit = 0.0; // doors closing: wait one step
        }
        let v_max = 16.0f64.min((2.0 * 0.7 * (limit - 1.0).max(0.0)).sqrt());
        self.v = if v_max > self.v { (self.v + 0.8 * dt).min(v_max) } else { v_max.max(self.v - 1.2 * dt) };
        let ds = (self.v * dt).min(limit.max(0.0));
        if ds <= 0.0 {
            self.v = 0.0;
        }
        // report the front: ds ahead of the server's front along its route
        let (mut seg, mut dist) = tr.front;
        let mut remaining = ds;
        let last = *tr.route.last().unwrap_or(&seg);
        for &s in &tr.route {
            let length = t.router.length(s);
            let start = if s == tr.front.0 { dist } else { 0.0 };
            if start + remaining <= length || s == last {
                seg = s;
                dist = length.min(start + remaining);
                break;
            }
            remaining -= length - start;
        }
        let (id, v, doors) = (self.id, self.v, self.doors);
        t.player_report(id, 7, seg, dist, v, doors);
    }
}

#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn take_over() {
    let Some(mut tr) = traffic("Berlin", "2026-12-17", 7.0 * 60.0) else {
        println!("SKIP: no Berlin data");
        return;
    };
    let dt = 0.5;
    for _ in 0..(20 * 60 * 2) {
        step(&mut tr, dt);
    }
    // a train standing at a stop with doors, with a few stops left on its trip
    let cands: Vec<u16> = tr
        .trains
        .values()
        .filter(|t| t.state == State::Dwell && t.trip().is_some_and(|trip| !trip.hidden && trip.real.len() > t.stop_index + 6))
        .map(|t| t.id)
        .collect();
    assert!(!cands.is_empty(), "a train stands at a stop");
    let id = cands[0];
    let other = tr.trains.values().find(|t| t.state == State::Running && t.driver.is_none()).map(|t| t.id).unwrap();
    println!("taking over {id} ({}) at {}", tr.trains[&id].describe(), tr.trains[&id].stop().unwrap().station);

    assert_eq!(tr.take_over(other, 7), (false, "the train must stand at a stop".to_string()), "a moving train");
    assert_eq!(tr.take_over(id, 7), (true, String::new()), "granted at the stop");
    assert!(!tr.take_over(id, 8).0, "not twice");
    if cands.len() > 1 {
        assert!(!tr.take_over(cands[cands.len() - 1], 7).0, "one train per player");
    }

    // the player drives it
    let mut driver = Driver { id, v: 0.0, doors: tr.trains[&id].doors == Doors::Open, door_timer: 0.0 };
    let (stop0, trip0, odo0, routes0) =
        (tr.trains[&id].stop_index, tr.trains[&id].trip_index, tr.trains[&id].odo, tr.stats.routes_set);
    for _ in 0..(12 * 60 * 2) {
        driver.step(&mut tr, dt);
        step(&mut tr, dt);
    }
    let t = &tr.trains[&id];
    let stops = (t.trip_index - trip0) * 100 + t.stop_index - stop0;
    println!("after 12 min: {:.0} m, {stops} stops, state {:?}, delay {:+.1} min", t.odo - odo0, t.state, t.delay);
    assert!(t.odo - odo0 > 2000.0, "it moved on with the player");
    assert!(stops >= 3, "stopped at the next stops ({stops})");
    assert!(
        tr.stats.player_spads == 0 && tr.stats.player_off_route == 0 && tr.stats.player_jumps == 0,
        "never past its authority, always on its route: {}",
        tr.stats
    );
    assert!(tr.stats.routes_set > routes0, "routes set ahead of the player's train");
    assert_eq!(t.driver, Some(7), "still the player's train");
    assert!(tr.check_overlaps().is_empty(), "no other train in its way {:?}", tr.check_overlaps());
    assert_eq!(tr.stats.passed_without_route, 0, "every main signal passed had its route");

    // hand-back while driving
    while tr.trains[&id].state != State::Running || tr.trains[&id].speed < 3.0 {
        driver.step(&mut tr, dt);
        step(&mut tr, dt);
    }
    assert!(!tr.hand_back(id, Some(8)), "only the driver can hand back");
    assert!(tr.hand_back(id, Some(7)) && tr.trains[&id].driver.is_none(), "handed back");
    let (odo1, stop1, trip1) = (tr.trains[&id].odo, tr.trains[&id].stop_index, tr.trains[&id].trip_index);
    for _ in 0..(6 * 60 * 2) {
        step(&mut tr, dt);
    }
    match tr.trains.get(&id) {
        None => println!("after the hand-back: finished"),
        Some(t) => {
            println!("after the hand-back: {:.0} m, stop {stop1} -> {}, state {:?}", t.odo - odo1, t.stop_index, t.state);
            assert!(
                t.odo > odo1 + 300.0 && (t.stop_index != stop1 || t.trip_index != trip1),
                "the AI drives on from there to its next stops"
            );
        }
    }

    // player leaves: the train goes back to the AI
    let t2 = tr.trains.values().find(|t| t.state == State::Dwell && !t.is_hidden() && t.driver.is_none()).map(|t| t.id).unwrap();
    assert!(tr.take_over(t2, 9).0);
    tr.player_left(9);
    assert!(tr.trains[&t2].driver.is_none(), "handed back when the player leaves");
}

/// The signal out of a stop is clear when a train is due to leave, as in the game, which sets
/// routes over the next stops: also for a train that comes in late, and for a player's train
/// (until 0.9.2 the server only set that route once the departure time was over).
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn signals_out_of_a_stop_are_clear_in_time() {
    // long enough on the smaller map for the player to change ends
    for (name, minutes) in [("Berlin", 25), ("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 100)] {
        let Some(mut tr) = traffic(name, "2026-12-23", 15.0 * 60.0) else {
            println!("SKIP: no data of {name}");
            continue;
        };
        for _ in 0..(3 * 60 * 2) {
            step(&mut tr, 0.5);
        }
        let ready = |t: &&mp_server::world::traffic::Train| t.state == State::Dwell && t.trip().is_some_and(|trip| !trip.hidden && !trip.is_service_run && trip.real.len() > t.stop_index + 8);
        let mut driver: Option<Driver> = None;
        // (player, late) -> (stops, signal clear when due)
        let mut seen: std::collections::BTreeMap<(bool, bool), (u32, u32)> = Default::default();
        let mut due: std::collections::HashSet<u16> = Default::default();
        for _ in 0..(minutes * 60 * 2) {
            if driver.is_none() {
                if let Some(id) = tr.trains.values().find(ready).map(|t| t.id) {
                    assert!(tr.take_over(id, 7).0);
                    driver = Some(Driver { id, v: 0.0, doors: tr.trains[&id].doors == Doors::Open, door_timer: 0.0 });
                }
            }
            // before the step: what stands and is due with it
            let next = tr.clock.minutes + 0.5 / 60.0;
            for t in tr.trains.values() {
                let last = t.trip().is_none_or(|trip| t.stop_index + 1 >= trip.real.len());
                if t.state != State::Dwell || last || t.turn_pending || t.parked {
                    due.remove(&t.id);
                } else if next >= t.depart_at.max(t.ready_at) && due.insert(t.id) {
                    let e = seen.entry((t.driver.is_some(), t.depart_at < t.stopped_since.unwrap_or(next))).or_default();
                    e.0 += 1;
                    e.1 += t.signal_routes.iter().any(|r| r.odo > t.odo - 1.0 && r.clear_at <= next) as u32;
                }
            }
            if let Some(d) = &mut driver {
                d.step(&mut tr, 0.5);
            }
            step(&mut tr, 0.5);
        }
        println!("{name}: (player, late) -> (stops, clear when due) {seen:?}; {:?}", driver.as_ref().map(|d| &tr.trains[&d.id]).map(|t| (t.trip_index, t.describe(), t.odo, t.delay)));
        let players: Vec<(u32, u32)> = seen.iter().filter(|x| x.0 .0).map(|x| *x.1).collect();
        let (stops, clear) = players.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        assert!(stops >= 6 && clear as f64 >= 0.93 * stops as f64, "{name}: player's train, {clear} of {stops}");
        let (stops, clear) = seen.iter().filter(|x| !x.0 .0).fold((0, 0), |a, b| (a.0 + b.1 .0, a.1 + b.1 .1));
        assert!(stops > 100 && clear as f64 >= 0.93 * stops as f64, "{name}: AI trains, {clear} of {stops}");
        assert!(tr.stats.player_spads == 0 && tr.stats.player_off_route == 0 && tr.check_overlaps().is_empty(), "{}", tr.stats);
    }
}

/// 40 minutes of traffic per map: departures, routes, speed limits.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn departures_routes_speed_limits() {
    let names = maps_with_data();
    if names.is_empty() {
        println!("SKIP: no map with both a map export and game data");
    }
    for name in names {
        println!("== {name}, 40 minutes");
        let mut tr = traffic(&name, "2026-12-18", 7.0 * 60.0).unwrap();
        println!("routing time {:.0} s", tr.route_set_time);
        // (train, signal) -> (minutes when set, odo of the signal)
        let mut pending: Vec<(u16, String, f64, f64)> = Vec::new();
        let (mut leads, mut early_exit) = (Vec::new(), Vec::new());
        let mut route_speeds: std::collections::BTreeMap<i64, u64> = Default::default();
        let (mut too_early, mut moved_in_dwell, mut over, mut at_signal_limit) = (0, 0, 0, 0);
        let (mut chained, mut unchained) = (0, 0);
        let mut worst = 0.0f64;
        // stops whose first route out was counted: (train, minute it stopped)
        let mut counted: std::collections::HashSet<(u16, u64)> = Default::default();
        while tr.clock.minutes < 7.0 * 60.0 + 40.0 {
            step(&mut tr, 0.5);
            let now = tr.clock.minutes;
            for (t, d) in std::mem::take(&mut tr.events) {
                if t != msg::ROUTE_SET {
                    continue;
                }
                let Some(train) = tr.trains.get(&(d.int("trainId") as u16)) else { continue };
                if let Some(e) = train.signal_routes.iter().find(|e| e.signal == d.str("signal")) {
                    pending.push((train.id, e.signal.clone(), now, e.odo));
                    // the speed the signal shows (km/h, -1: no limit)
                    *route_speeds.entry(e.speed.map_or(-1, |v| v.round() as i64)).or_default() += 1;
                }
                // not for a late train: it may leave 8 s after arriving
                let in_time = train.stopped_since.is_some_and(|t| (train.depart_at - t) * 60.0 >= 20.0);
                if train.state == State::Dwell && in_time && counted.insert((train.id, train.stopped_since.unwrap_or(now).to_bits())) {
                    // the first route out: until it may leave; the routes after it follow one
                    // by one
                    early_exit.push((train.depart_at.max(train.ready_at) - now) * 60.0);
                }
            }
            for t in tr.trains.values() {
                // the game sets a train's routes one after the other: in the order of the
                // signals (the routing time of each: unit test routes_wait_for_the_game_rules)
                let mut clear: Vec<(f64, f64)> = t.signal_routes.iter().map(|e| (e.odo, e.clear_at)).collect();
                clear.sort_by(|a, b| a.0.total_cmp(&b.0));
                for w in clear.windows(2) {
                    if w[1].1 + 1e-9 >= w[0].1 {
                        chained += 1;
                    } else {
                        unchained += 1;
                    }
                }
                if t.state == State::Dwell && t.speed > 0.0 {
                    moved_in_dwell += 1;
                }
                for e in &t.signal_routes {
                    if t.odo > e.odo + 0.5 && now < e.clear_at - 1e-9 {
                        too_early += 1;
                    }
                }
                if t.driver.is_none() && t.state == State::Running {
                    let limit = tr.current_limit(t);
                    if t.signal_limit.is_some_and(|l| l < 41.0 / 3.6) && t.speed > 1.0 {
                        at_signal_limit += 1;
                    }
                    if t.speed * 3.6 > limit * 3.6 + 1.0 {
                        over += 1;
                        worst = worst.max((t.speed - limit) * 3.6);
                    }
                }
            }
            pending.retain(|(id, sig_id, t0, odo)| match tr.trains.get(id) {
                Some(t) if t.odo > odo + 0.5 => {
                    // self-block signals: the game sets them without routing time, a train
                    // following another gets the route as soon as the block ahead is free
                    if !tr.map.signal(sig_id).is_some_and(|s| s.auto_block) {
                        leads.push((now - t0) * 60.0);
                    }
                    false
                }
                Some(_) => true,
                None => false,
            });
        }
        let late = leads.iter().filter(|x| **x < 10.0).count();
        let well_before = early_exit.iter().filter(|x| **x > 15.0).count();
        println!(
            "{} routes passed, {late} set less than 10 s before; {} set at a stop, {well_before} over 15 s before the train may leave",
            leads.len(),
            early_exit.len()
        );
        println!("route speeds set: {route_speeds:?}; signal speeds: {:?}, one-block aspects {}", tr.signal_speeds.stats, tr.stats.one_block_aspects);
        assert!(!early_exit.is_empty() && well_before as f64 >= 0.8 * early_exit.len() as f64, "routes out of a station are set well before departure");
        // a train close behind another gets its route only when the game has released the
        // track behind the other (release time): then it may come less than 10 s ahead
        assert!(late as f64 <= 0.025 * leads.len() as f64, "routes reach the clients early (under 2.5 % less than 10 s ahead)");
        assert_eq!(too_early, 0, "no train passes a signal before the routing time has gone by");
        assert!(chained > 0 && unchained == 0, "a train's routes clear one after the other ({chained} chained, {unchained} not)");
        assert_eq!(moved_in_dwell, 0, "trains stay at the stop until their departure");
        if tr.signal_speeds.unprobed < tr.signal_speeds.route_signals {
            assert!(route_speeds.keys().any(|v| *v > 0 && *v <= 40), "routes at 40 km/h or less set");
            assert!(at_signal_limit > 0, "trains drive under a signal's limit of 40 km/h or less");
        } else {
            println!("SKIP slow route checks: the map export has no route speeds yet");
        }
        assert_eq!(over, 0, "never faster than the limits ({over} train-steps over, worst {worst:.1} km/h)");
        assert!(
            tr.stats.passed_without_route == 0 && tr.check_overlaps().is_empty() && tr.stats.removed_stuck == 0,
            "signals and blocks, nothing stuck: {}",
            tr.stats
        );
    }
}

/// A train that changes ends keeps its limits, as in the game: out of Innsbrucker Platz
/// (15 km/h at the platform) it stays at 15 until the sign past the exit signal Ip#A2, and
/// is faster after it.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn doors_stay_open_between_trips() {
    let Some(mut tr) = traffic("Berlin", "2026-12-21", 7.0 * 60.0) else {
        println!("SKIP: no Berlin data");
        return;
    };
    // train -> (trip, arrived at its last stop, doors shut there)
    let mut at_end: std::collections::HashMap<u16, (usize, f64, bool)> = Default::default();
    let (mut turned, mut service) = (0, 0);
    let mut longest = 0.0f64;
    for _ in 0..(40 * 60 * 2) {
        step(&mut tr, 0.5);
        let now = tr.clock.minutes;
        for t in tr.trains.values().filter(|t| t.trip().is_some()) {
            if t.trip().unwrap().is_service_run {
                assert!(t.doors != Doors::Open, "{}: train {} opens on a service run", tr.clock, t.id);
                assert_eq!(t.load, 0.0, "{}: train {} has passengers on a service run", tr.clock, t.id);
            }
            if t.state != State::Dwell {
                at_end.remove(&t.id);
                continue;
            }
            if t.stop_index + 1 == t.trip().unwrap().real.len() && t.doors == Doors::Open {
                at_end.entry(t.id).or_insert((t.trip_index, now, false));
            }
            if let Some(e) = at_end.get_mut(&t.id) {
                e.2 |= t.doors != Doors::Open;
                if t.trip_index > e.0 {
                    let (_, since, shut) = at_end.remove(&t.id).unwrap();
                    if t.trip().unwrap().is_service_run {
                        assert!(shut, "{}: train {}: doors open into a service run", tr.clock, t.id);
                        service += 1;
                    } else {
                        assert!(!shut, "{}: train {} shut its doors between two trips", tr.clock, t.id);
                        assert!(t.doors == Doors::Open);
                        longest = longest.max((now - since) * 60.0);
                        turned += 1;
                    }
                }
            }
        }
    }
    println!("{turned} trips started with the doors open (at most {longest:.0} s after arriving), {service} service runs");
    // 10 s, the walk along the train (at most 110 m), 10 s: then the ends are changed
    assert!(turned > 20 && longest < 100.0, "{turned} {longest:.0}");
}

#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn limits_survive_a_change_of_ends() {
    let Some(mut tr) = traffic("Berlin", "2026-12-21", 13.0 * 60.0) else {
        println!("SKIP: no Berlin data");
        return;
    };
    let mut came_in = std::collections::HashSet::new(); // trains seen arriving under the limit
    let (mut left, mut faster) = (0, 0);
    let mut last = std::collections::HashMap::new();
    for _ in 0..(75 * 60 * 2) {
        step(&mut tr, 0.5);
        for t in tr.trains.values() {
            let before = last.insert(t.id, t.front.0);
            let kmh = t.speed * 3.6;
            match t.front.0 {
                1572 if kmh > 1.0 => {
                    came_in.insert(t.id);
                }
                1573 if came_in.contains(&t.id) => {
                    assert!(kmh <= 15.5, "{}: train {} leaves at {kmh:.0} km/h", tr.clock, t.id);
                    left += (kmh > 14.0) as u32;
                }
                1625 if came_in.contains(&t.id) && kmh > 40.0 => faster += (before == Some(1625)) as u32,
                _ => {}
            }
        }
    }
    println!("{} trains came in, {left} steps out at 15 km/h, {faster} steps faster after the sign", came_in.len());
    assert!(left > 0 && faster > 0, "trains left the terminus under its limit and sped up after it");
}

/// Wt#S4 in Berlin: a limit ends 76 m before the next one (50) starts. The last bogie of a 77 m
/// train has passed the end before its first one gets to the 50: that stays, as in the game
/// (its log: "the game allows 50 km/h here, the server drives 55").
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn a_limit_right_behind_the_end_of_another_stays() {
    let Some(mut tr) = traffic("Berlin", "2026-12-22", 10.0 * 60.0) else {
        println!("SKIP: no Berlin data");
        return;
    };
    let mut behind = std::collections::HashSet::new();
    for _ in 0..(45 * 60 * 2) {
        step(&mut tr, 0.5);
        for t in tr.trains.values().filter(|t| t.length < 80.0 && t.trail.contains(&822) && t.front.0 == 361 && t.front.1 > 55.0) {
            assert_eq!(t.sign_limit.map(|v| (v * 3.6).round()), Some(50.0), "{}: train {} at {:.0} m", tr.clock, t.id, t.front.1);
            behind.insert(t.id);
        }
    }
    println!("{} short trains", behind.len());
    assert!(!behind.is_empty());
}

/// Hamburg's boards behind diverging routes end the limit of the signal before them, once the
/// last bogie has passed: trains don't creep on to the next main signal.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn boards_end_a_signals_limit() {
    let Some(mut tr) = traffic("Hamburg", "2026-12-22", 7.0 * 60.0) else {
        println!("SKIP: no Hamburg data");
        return;
    };
    let is_board = |s: &&mp_server::mapdata::Signal| s.cls.as_deref() == Some("SpeedLimitSignal") && s.limit_type == Some(1);
    let map = tr.map.clone();
    let boards: Vec<_> = map.signals.iter().filter(is_board).map(|s| (s.segment.unwrap(), s.distance, s.speed_limit.unwrap() / 3.6)).collect();
    assert!(!boards.is_empty());
    // train -> (where its last bogie has passed the board, the signal's limit it is under until then)
    let mut under: std::collections::HashMap<u16, (f64, f64)> = Default::default();
    let mut ended = 0;
    for _ in 0..(40 * 60 * 2) {
        step(&mut tr, 0.5);
        for t in tr.trains.values() {
            let at = boards.iter().find(|b| b.0 == t.front.0 && b.1 <= t.front.1 && t.front.1 < b.1 + 15.0);
            if let (Some(&(_, d, limit)), Some(now)) = (at, t.signal_limit) {
                if now < limit - 0.1 && now < 41.0 / 3.6 {
                    under.entry(t.id).or_insert((t.odo - (t.front.1 - d) + t.length, now));
                }
            }
            if let Some(&(odo, was)) = under.get(&t.id).filter(|u| t.odo >= u.0) {
                // (the next main signal may have set its own by now)
                assert!(t.signal_limit != Some(was), "{}: train {} still at {:?} at {odo:.0} m", tr.clock, t.id, t.signal_limit);
                under.remove(&t.id);
                ended += 1;
            }
        }
    }
    println!("{ended} limits ended");
    assert!(ended > 10, "{ended}");
}

/// What goes wrong in the simulation is in the server's log, once and with the world's time.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn problems_are_logged() {
    let (dir, name) = (data_dir(), "Berlin");
    let (Some(map), Some(data)) = (maps::find_export(name, &dir), maps::find_data(name, &dir)) else {
        println!("SKIP: no Berlin data");
        return;
    };
    let (map, mut data) = (MapData::load(&map).unwrap(), GameData::load(&data).unwrap());
    let off_map = data.mark_off_map(&map);
    let day = dates::parse_iso("2026-12-22").unwrap();
    let mut world = mp_server::world::World::new(Arc::new(map), Arc::new(data), off_map, day, 600.0, 1.0, 3, 1);
    world.take_log();
    let text = format!("{}: something went wrong", world.clock());
    world.traffic.problems.push(text);
    assert_eq!(world.take_log(), ["[Problem] 2026-12-22 10:00:00: something went wrong"]);
    assert!(world.take_log().is_empty());
}

/// Service runs leave as the game's AI: 8 s after they stopped at the earliest, up to
/// 1.5 min before the timetable. On all lines: how early one train is hangs on seconds.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn service_runs_leave_early() {
    let Some(mut tr) = traffic("Berlin", "2026-12-21", 20.0 * 60.0 + 27.0) else {
        println!("SKIP: no Berlin data");
        return;
    };
    // train -> (since, departure, stop) while it stands
    let mut stands: std::collections::HashMap<u16, (f64, f64, String)> = Default::default();
    let (mut early, mut left) = (0, 0);
    for _ in 0..(12 * 60 * 5) {
        step(&mut tr, 0.2);
        let now = tr.clock.minutes;
        for t in tr.trains.values().filter(|t| t.trip().is_some_and(|x| x.is_service_run)) {
            if t.state == State::Dwell {
                let stop = t.stop().unwrap().station.clone();
                stands.entry(t.id).or_insert((t.stopped_since.unwrap_or(now), t.depart_at, stop));
            } else if let Some((since, departure, stop)) = stands.remove(&t.id) {
                let (dwell, ahead) = ((now - since) * 60.0, (departure - now) * 60.0);
                println!("{} {} train {} left {stop} after {dwell:.0} s, {ahead:.0} s before the timetable", tr.clock, t.trip().unwrap().line, t.id);
                assert!(dwell > 7.5 && ahead < 90.5);
                left += 1;
                early += (ahead > 1.0) as u32;
            }
        }
    }
    assert!(left >= 4 && early >= 2, "{early} of {left} left early");
}

fn check_signals(name: &str, change: impl Fn(&mut MapData)) -> Option<(Arc<MapData>, Report)> {
    let dir = data_dir();
    let mut map = MapData::load(&maps::find_export(name, &dir)?).unwrap();
    let mut data = GameData::load(&maps::find_data(name, &dir)?).unwrap();
    data.mark_off_map(&map);
    change(&mut map);
    let map = Arc::new(map);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
    Some((map.clone(), check_map(map, Arc::new(data), 3, threads)))
}

/// The games of the players give out the depot tracks themselves, and other ones: the clients are
/// told ours when a train appears, and those that join later too.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn clients_know_the_depot_tracks() {
    for name in maps_with_data() {
        let Some(mut tr) = traffic(&name, "2026-12-21", 14.0 * 60.0) else { continue };
        let (mut told, mut expected) = (0, 0);
        for _ in 0..(20 * 60) {
            step(&mut tr, 1.0);
            let events = std::mem::take(&mut tr.events);
            for (i, (_, d)) in events.iter().enumerate().filter(|(_, e)| e.0 == msg::TRAIN_SPAWN) {
                let id = d.int("trainId");
                let Some(t) = tr.trains.get(&(id as u16)) else { continue };
                let joins = tr.platform_messages(t);
                for (k, trip) in t.chain.iter().enumerate() {
                    for (real, in_depot) in [(0, trip.starts_in_depot), (trip.real.len() - 1, trip.ends_in_depot)] {
                        let stop = trip.real_stop(real);
                        if !in_depot || !trip.depot_stops().contains(&real) {
                            continue;
                        }
                        let ours = |m: &mp_proto::Data| {
                            m.int("trainId") == id
                                && m.str("tripKey") == trip.game_key()
                                && m.int("stopIndex") == trip.real[real] as i64 + 1
                                && Some(m.str("platform")) == stop.platform.as_deref()
                        };
                        expected += 1;
                        assert!(events[i..].iter().any(|e| e.0 == msg::TRAIN_PLATFORM && ours(&e.1)), "{name}: {} {}", trip.game_key(), stop.station);
                        assert!(k < t.trip_index || joins.iter().any(ours), "{name}: joined later: {}", trip.game_key());
                        told += 1;
                    }
                }
            }
        }
        println!("{name}: {told} of {expected} depot tracks");
        assert!(told > 0, "{name}");
    }
}

/// On every map: whatever run a player drives, no signal on the way stays at stop.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn every_signal_clears_for_a_driver() {
    for name in maps_with_data() {
        let Some((map, report)) = check_signals(&name, |_| {}) else { continue };
        let w = &report.watcher;
        println!("{name}: {} runs, {} over other platforms, {} signals passed {} times", report.runs, report.runs_over_other_platforms, w.signals.len(), w.passed);
        assert!(w.findings.is_empty(), "{name}: {:#?}", w.report(&map));
        assert!(report.not_run.is_empty(), "{name}: {:#?}", report.not_run);
        assert!(report.runs > 20 && w.signals.len() > 50 && w.passed > report.runs);
        if name == "Hamburg" {
            assert_eq!(report.dropped_platforms, ["KE/3 for KE/4"]);
            assert_eq!(report.dead_ends, ["service 17:25 BT->Bba, BA/1 -> Bba/81"], "turns the wrong way at BT/1");
        } else {
            assert!(report.dead_ends.is_empty(), "{name}: {:?}", report.dead_ends);
        }
    }
}

/// Without the routes past Hamburg's signs for turning trains, the routes end at the signs, as
/// they once did for every train: the check has to see the signs at stop.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn the_signal_check_notices_a_signal_at_stop() {
    let changed = check_signals("Hamburg", |map| {
        for sig in &mut map.signals {
            let short: Vec<_> = sig.routes.iter().filter(|r| r.shunting).map(|r| r.segments.clone()).collect();
            sig.routes.retain(|r| r.shunting || !short.contains(&r.segments));
        }
    });
    let Some((map, report)) = changed else {
        println!("SKIP: no Hamburg data");
        return;
    };
    let found: Vec<&str> = report.watcher.findings.keys().filter(|k| k.1 == Kind::RouteEnds).map(|k| map.signals[k.0].id.as_str()).collect();
    println!("{found:?}");
    assert!(found.iter().any(|id| id.contains("ShuntingStopSign")), "{:#?}", report.watcher.report(&map));
}
