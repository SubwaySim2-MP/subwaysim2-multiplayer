//! Rules of the game's Lua that no map uses today, on a made-up line of three stations: what
//! signs do to a train's limits (temporary ones, raising at the first bogie, ending every other
//! limit), waiting time and approval before the route out of a stop, routes into a track with a
//! train on it, and destinations an interlocking route is not for. Also how trains brake, two
//! signs at one place, switches on track without routes, and a player who drives a train.
//!
//!   A (aim at 300, signal A1 at 310)   segments 1 (400 m), 2 (1000 m)
//!   B (aim at 500, signal B1 at 510)   segment 3 (1000 m)
//!   C (aim at 500, signal C1 at 510)   segment 4 (1000 m), the end

mod common;

use std::sync::Arc;

use mp_proto::{msg, Data};
use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::world::clock::WorldClock;
use mp_server::world::traffic::{Doors, State, Traffic, Train};
use serde_json::{json, Value};

use common::Driver;

const TRAIN: f64 = 100.0;
/// minutes: departure of the first trip
const START: f64 = 600.0;

fn signal(id: &str, segment: i64, distance: f64, route: Option<(&str, [i64; 2])>) -> Value {
    let routes: Vec<Value> = route.iter().map(|(to, segments)| json!({ "target": to, "segments": segments, "targetDistance": 510.0 })).collect();
    json!({ "id": id, "name": format!("L#{id}"), "class": "MainSignal", "segment": segment, "distance": distance, "limitType": 1,
        "autoBlock": false, "terminatesRoute": true, "routes": routes,
        "aspects": { "Hp0": { "type": 2, "speed": 0 }, "Hp1": { "type": 1, "speed": 70 }, "Hp2": { "type": 1, "speed": 40 }, "Hp4": { "type": 4, "speed": 15 } },
        "routeSpeeds": { "free": ["Hp1", 70], "onSight": ["Hp4", 15], "interlocking": { "Hp1": 70, "Hp2": 40 } } })
}

fn sign(id: &str, distance: f64, limit: f64, kind: i64, more: Value) -> Value {
    let mut s = json!({ "id": id, "class": "SpeedLimitSignal", "segment": 2, "distance": distance, "limitType": kind, "speedLimit": limit });
    s.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    s
}

fn stop(station: &str, departure: f64, more: Value) -> Value {
    let mut s = json!({ "station": { "$station": station }, "platform": 1, "departure": departure });
    s.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    s
}

/// A trip that starts `at` minutes after START.
fn trip(at: f64, stops: Vec<Value>) -> Value {
    json!({ "line": "U9", "departureTime": START + at, "trainCompositions": { "T": 1 }, "stops": stops })
}

struct Line {
    signs: Vec<Value>,
    /// the SpeedLimit channel of segment 2
    limits: Value,
    trips: Vec<Value>,
    routes: Value,
    /// no signals, but switches on both ends of a segment 5 beside segment 3, set like this
    switches: Option<Value>,
}

impl Line {
    fn new(trips: Vec<Value>) -> Line {
        Line { signs: vec![], limits: json!({ "start": 70 }), trips, routes: json!([]), switches: None }
    }

    fn data(&self) -> GameData {
        let timetables: serde_json::Map<String, Value> = self.trips.iter().enumerate().map(|(i, t)| ((i + 1).to_string(), t.clone())).collect();
        let mut v = json!({ "format": "SWS2_Multiplayer.gamedata", "version": 1, "mapName": "Line", "timetables": timetables,
            "stations": { "A": { "nameFull": "Anfang" }, "B": { "nameFull": "Bahnhof" }, "C": { "nameFull": "City" } },
            "compositions": { "T": { "length": TRAIN, "vmax": 70 } } });
        if self.routes != json!([]) {
            v["interlockings"] = json!({ "Il": { "routes": self.routes } });
        }
        GameData::from_value(&v, "test".into()).unwrap()
    }

    fn traffic(&self) -> Traffic {
        let lengths = [400.0, 1000.0, 1000.0, 1000.0];
        let mut segments = Vec::new();
        for (i, length) in lengths.into_iter().enumerate() {
            let id = i as i64 + 1;
            let limits = if id == 2 { self.limits.clone() } else { json!({ "start": 70 }) };
            segments.push(json!({ "id": id, "length": length, "reverse": id + 10, "next": if id < 4 { vec![id + 1] } else { vec![] }, "channels": { "SpeedLimit": limits } }));
            segments.push(json!({ "id": id + 10, "length": length, "reverse": id, "next": if id > 1 { vec![id + 9] } else { vec![] } }));
        }
        let mut signals =
            vec![signal("A1", 1, 310.0, Some(("B1", [1, 3]))), signal("B1", 3, 510.0, Some(("C1", [3, 4]))), signal("C1", 4, 510.0, None)];
        signals[0]["routes"][0]["segments"] = json!([1, 2, 3]);
        signals.extend(self.signs.iter().cloned());
        if self.switches.is_some() {
            signals.clear();
            for s in &mut segments {
                s["channels"]["OperationMode"] = json!({ "start": 2 });
            }
            segments[2]["next"] = json!([3, 5]);
            segments[5]["next"] = json!([12, 15]);
            for (id, next) in [(5, vec![]), (15, vec![])] as [(i64, Vec<i64>); 2] {
                segments.push(json!({ "id": id, "length": 1000.0, "reverse": 20 - id, "next": next, "channels": { "OperationMode": { "start": 2 } } }));
            }
        }
        let platform = |segment: i64, aim: f64| json!([{ "number": 1, "segments": [segment], "aimSegments": [segment], "aimDistances": [aim] }]);
        let map = json!({ "format": "SWS2_Multiplayer.map", "version": 1, "mapName": "Line", "segments": segments, "signals": signals,
            "switchStates": self.switches.clone().unwrap_or(json!({})),
            "stations": [{ "nameShort": "A", "platforms": platform(1, 300.0) }, { "nameShort": "B", "platforms": platform(3, 500.0) },
                         { "nameShort": "C", "platforms": platform(4, 500.0) }] });
        let map = MapData::from_value(&map, "test".into()).unwrap();
        assert!(map.validate().is_empty(), "{:?}", map.validate());
        let mut data = self.data();
        let off = data.mark_off_map(&map);
        assert!(off.is_empty(), "{off:?}");
        let clock = WorldClock::new(20_000, 1440.0 + START - 3.0, 1.0);
        Traffic::new(Arc::new(map), Arc::new(data), clock, 3, 1, off)
    }
}

/// Lets the trip's train appear; the messages so far come with the next step().
fn start(tr: &mut Traffic, trip: i64) -> u16 {
    let trip = tr.data.timetables[&trip].clone();
    let id = tr.run_only(vec![trip], 1, 0);
    for _ in 0..1800 {
        tr.clock.advance(DT);
        tr.update(DT);
        if tr.trains.contains_key(&id) {
            return id;
        }
    }
    panic!("the train does not appear: {:?}", tr.problems);
}

const DT: f64 = 0.1;

fn step(tr: &mut Traffic) -> Vec<(u8, Data)> {
    tr.clock.advance(DT);
    tr.update(DT);
    std::mem::take(&mut tr.events)
}

fn kmh(limit: Option<f64>) -> Option<f64> {
    limit.map(|v| (v * 3.6).round())
}

/// Metres the front is past `distance` on segment 2 of a train from A.
fn past(t: &Train, distance: f64) -> f64 {
    t.odo - (100.0 + distance)
}

/// Runs the train of a line with these signs from A to B; `check` sees it after every step.
fn run(line: &Line, mut check: impl FnMut(&Traffic, &Train)) {
    let mut tr = line.traffic();
    let id = start(&mut tr, 1);
    for _ in 0..(15.0 * 60.0 / DT) as usize {
        step(&mut tr);
        let t = &tr.trains[&id];
        assert!(t.speed <= tr.current_limit(t) + 0.3, "{:.1} m/s at {:.0} m, allowed {:.1}", t.speed, t.odo, tr.current_limit(t));
        check(&tr, t);
        if t.stop_index == 1 && t.state == State::Dwell {
            return;
        }
    }
    panic!("the train does not get to B");
}

fn a_to_b() -> Vec<Value> {
    vec![trip(0.0, vec![stop("A", 0.0, json!({})), stop("B", 5.0, json!({}))])]
}

/// Temporary signs have a limit of their own: another sign does not end it (SpeedLimitType).
#[test]
fn temporary_signs_are_kept_apart() {
    let mut line = Line::new(a_to_b());
    let none = || json!({});
    line.signs = vec![sign("a", 200.0, 40.0, 2, none()), sign("b", 300.0, 30.0, 3, none()), sign("c", 500.0, 60.0, 2, none()), sign("d", 700.0, 999.0, 3, none())];
    let mut seen = [0; 3];
    run(&line, |_, t| {
        let limits = (kmh(t.sign_limit), kmh(t.temp_limit));
        match (past(t, 300.0), past(t, 500.0), past(t, 700.0)) {
            (b, c, _) if b > 5.0 && c < 0.0 => (assert_eq!(limits, (Some(40.0), Some(30.0))), seen[0] += 1).1,
            (_, c, d) if c > TRAIN && d < 0.0 => (assert_eq!(limits, (Some(60.0), Some(30.0))), seen[1] += 1).1,
            (_, _, d) if d > TRAIN => (assert_eq!(limits, (Some(60.0), None)), seen[2] += 1).1,
            _ => {}
        }
    });
    assert!(seen.iter().all(|&n| n > 5), "{seen:?}");
}

/// Where one limit ends at once and another one starts at the same place, the new one stays, however the
/// map lists them (Berlin, after Schlesisches Tor).
#[test]
fn a_limit_that_starts_where_another_ends_stays() {
    for turned in [false, true] {
        let mut line = Line::new(a_to_b());
        line.signs = vec![sign("a", 200.0, 30.0, 2, json!({})), sign("b", 500.0, 999.0, 2, json!({ "limitImmediate": true })), sign("c", 500.0, 50.0, 2, json!({}))];
        if turned {
            line.signs.swap(1, 2);
        }
        let mut seen = 0;
        run(&line, |_, t| {
            if past(t, 500.0) > TRAIN {
                assert_eq!(kmh(t.sign_limit), Some(50.0));
                seen += 1;
            }
        });
        assert!(seen > 5);
    }
}

/// Trains brake with 0.8 m/s² right to the stop, however long the server's steps are
/// (TrainAIController.deceleration).
#[test]
fn trains_brake_as_in_the_game() {
    for dt in [0.1, 0.2, 0.5] {
        let line = Line::new(a_to_b());
        let mut tr = line.traffic();
        let id = start(&mut tr, 1);
        let mut braking = Vec::new();
        while tr.trains[&id].stop_index == 0 || tr.trains[&id].state != State::Dwell {
            tr.clock.advance(dt);
            tr.update(dt);
            let t = &tr.trains[&id];
            if let Some(rest) = t.target.filter(|&s| t.stop_index == 1 && (3.0..100.0).contains(&s)) {
                braking.push(t.speed * t.speed / 2.0 / rest);
            }
        }
        assert!(braking.len() > 10);
        assert!(braking.iter().all(|a| (0.79..0.81).contains(a)), "steps of {dt} s: {braking:.2?}");
    }
}

/// On track without routes a train sets the switches itself: it stops 5 m before one that is set
/// wrong, or 25 m before where only the way back is, sets it after 3 s and goes on 5 s later
/// (TrainAIController._driveToLocation). The next train finds it set.
#[test]
fn trains_set_the_switches_on_track_without_routes() {
    // segment 5 branches off behind segment 2, or joins in front of segment 3; the export names a
    // switch by the way back over it
    for (state, before) in [(json!({ "12": 5 }), Some(5.0)), (json!({ "3": 15 }), Some(25.0)), (json!({}), None)] {
        let mut line = Line::new(vec![trip(0.0, vec![stop("A", 0.0, json!({})), stop("B", 5.0, json!({}))]), trip(20.0, vec![stop("A", 0.0, json!({})), stop("B", 5.0, json!({}))])]);
        line.switches = Some(state.clone());
        let mut tr = line.traffic();
        for (trip, stops_at) in [(1, before), (2, None)] {
            while trip == 2 && tr.clock.minutes < 1440.0 + START + 17.0 {
                tr.clock.advance(DT);
            }
            let id = start(&mut tr, trip);
            let (mut stood, mut at) = (0.0, None);
            while tr.trains[&id].stop_index == 0 || tr.trains[&id].state != State::Dwell {
                step(&mut tr);
                let t = &tr.trains[&id];
                if t.state == State::Running && t.speed < 0.01 && t.front.0 == 2 {
                    stood += DT;
                    at = Some(1000.0 - t.front.1);
                }
            }
            match (at, stops_at) {
                (Some(at), Some(before)) => {
                    assert!((at - before - 0.5_f64).abs() < 0.1, "{state}: stands {at:.1} m before the switch");
                    assert!((7.5..9.0).contains(&stood), "{state}: stands {stood:.1} s");
                }
                (at, before) => assert_eq!(at, before, "{state}, trip {trip}"),
            }
            tr.trains.clear();
        }
    }
}

/// A higher limit counts from the last bogie on, or from the first one where the sign says so
/// (BaseSignal.onTrainHasPassed, immediateSpeedLimitIncrease).
#[test]
fn a_limit_rises_at_the_first_bogie_where_the_sign_says_so() {
    for (immediate, at) in [(false, TRAIN - 2.6), (true, 2.6)] {
        let mut line = Line::new(a_to_b());
        line.signs = vec![sign("a", 200.0, 30.0, 2, json!({})), sign("b", 500.0, 50.0, 2, json!({ "limitImmediate": immediate }))];
        let mut rises = None;
        run(&line, |_, t| {
            if kmh(t.sign_limit) == Some(50.0) {
                rises.get_or_insert(past(t, 500.0));
            }
        });
        let rises = rises.unwrap();
        assert!((at..at + 2.0).contains(&rises), "immediate {immediate}: after {rises:.1} m, not {at:.1}");
    }
}

/// A sign that ends every other limit does so where the train's front passes it: those of the other
/// signs and of the signals, and the track's on the part of the train before it
/// (SpeedLimitSignal.applySupersedingLimit).
#[test]
fn a_sign_ends_every_other_limit() {
    for supersedes in [false, true] {
        let mut line = Line::new(a_to_b());
        line.signs = vec![sign("a", 200.0, 40.0, 2, json!({})), sign("b", 300.0, 30.0, 3, json!({})), sign("c", 500.0, 50.0, 2, json!({ "limitSupersedes": supersedes }))];
        line.limits = json!({ "start": 70, "changes": [[350, 20], [499, 70]] });
        let mut seen = 0;
        run(&line, |tr, t| {
            if (0.5..TRAIN - 10.0).contains(&past(t, 500.0)) {
                let limits = (kmh(t.sign_limit), kmh(t.temp_limit), kmh(t.signal_limit), kmh(Some(tr.current_limit(t))));
                let expected = if supersedes { (Some(50.0), None, None, Some(50.0)) } else { (Some(40.0), Some(30.0), Some(70.0), Some(20.0)) };
                assert_eq!(limits, expected, "supersedes {supersedes}, {:.1} m past the sign", past(t, 500.0));
                seen += 1;
            }
        });
        assert!(seen > 20, "{seen}");
    }
}

/// Seconds from the arrival at B until the route out is set, and from then until the departure
/// in the timetable (4 min after the arrival at the earliest).
fn route_out_of_b(settings: Value) -> (f64, f64) {
    let line = Line::new(vec![trip(0.0, vec![stop("A", 0.0, json!({})), stop("B", 8.0, settings), stop("C", 12.0, json!({}))])]);
    let mut tr = line.traffic();
    let id = start(&mut tr, 1);
    let mut arrived = None;
    for _ in 0..(20.0 * 60.0 / DT) as usize {
        let set = step(&mut tr).iter().any(|(kind, d)| *kind == msg::ROUTE_SET && d.str("signal") == "B1");
        let (t, now) = (&tr.trains[&id], tr.clock.minutes);
        if t.stop_index == 1 && t.state == State::Dwell {
            arrived.get_or_insert(now);
        }
        if set {
            return (arrived.map_or(-1.0, |a| (now - a) * 60.0), (1440.0 + START + 8.0 - now) * 60.0);
        }
    }
    panic!("no route out of B");
}

/// The route out of a stop is set at most 4 min before the departure, or as early as the stop
/// says (RouteSection.setTimetableInfo); how early the route into it comes, that doesn't change.
#[test]
fn routes_out_of_a_stop_wait_for_its_time() {
    assert_eq!(route_out_of_b(json!({})).1.round(), 240.0);
    assert_eq!(route_out_of_b(json!({ "routeSettingMaxETA": 0.5 })).1.round(), 30.0);
    // the route into B leaves A with 4 min, not with the 0.5 of B
    let line = Line::new(vec![trip(0.0, vec![stop("A", 0.0, json!({})), stop("B", 8.0, json!({ "routeSettingMaxETA": 0.1 }))])]);
    let mut tr = line.traffic();
    start(&mut tr, 1);
    let into_b = (0..3000).find(|_| step(&mut tr).iter().any(|(kind, d)| *kind == msg::ROUTE_SET && d.str("signal") == "A1"));
    assert!(into_b.is_some() && (1440.0 + START - tr.clock.minutes) * 60.0 > 60.0, "set {:.2} min before", 1440.0 + START - tr.clock.minutes);
}

/// routeSettingWaitTimer: the train waits that long at the stop first.
#[test]
fn routes_out_of_a_stop_wait_for_its_timer() {
    let early = json!({ "routeSettingMaxETA": 60 });
    assert_eq!(route_out_of_b(early).0, -1.0, "set before the train is there");
    let (waited, _) = route_out_of_b(json!({ "routeSettingMaxETA": 60, "routeSettingWaitTimer": 45 }));
    assert!((30.0..=46.0).contains(&waited), "{waited:.1} s after the arrival: 45 s from where it rolled out slowly");
}

/// waitForDepartureApproval: not before the train stands there.
#[test]
fn routes_out_of_a_stop_wait_for_the_approval() {
    let (waited, _) = route_out_of_b(json!({ "routeSettingMaxETA": 60, "waitForDepartureApproval": "x" }));
    assert!((0.0..2.0).contains(&waited), "{waited:.1}");
}

/// allowOnSight: the route into the stop is set although a train stands there, on sight; the train
/// stops behind the other one and goes on once that has left.
#[test]
fn a_route_into_an_occupied_track_on_sight() {
    for allowed in [false, true] {
        let line = Line::new(vec![
            trip(0.0, vec![stop("B", 0.0, json!({})), stop("C", 4.0, json!({}))]),
            trip(1.0, vec![stop("A", 0.0, json!({})), stop("B", 3.0, json!({ "allowOnSight": allowed }))]),
        ]);
        let mut tr = line.traffic();
        let first = start(&mut tr, 1);
        tr.trains.get_mut(&first).unwrap().depart_at += 7.0; // it stays a while
        let second = start(&mut tr, 2);
        let (mut on_sight, mut closest, mut arrived) = (None, f64::INFINITY, false);
        for _ in 0..(20.0 * 60.0 / DT) as usize {
            for (kind, d) in step(&mut tr) {
                if kind == msg::ROUTE_SET && d.str("signal") == "A1" {
                    on_sight = Some(d.int("onSight"));
                }
            }
            let Some(own) = tr.trains.get(&second) else { panic!("the train is gone: {:?}", tr.problems) };
            let place = |t: &Train| t.front.1 + [0.0, 400.0, 1400.0, 2400.0][t.front.0 as usize - 1];
            if let Some(other) = tr.trains.get(&first) {
                closest = closest.min(place(other) - TRAIN - place(own));
                if other.stop_index == 0 && other.state == State::Dwell && !allowed {
                    assert!(on_sight.is_none(), "no route with a train on the track");
                }
            }
            if own.stop_index == 1 && own.state == State::Dwell {
                arrived = true;
                break;
            }
        }
        assert!(arrived, "allowed {allowed}: never at B");
        assert_eq!(on_sight, Some(if allowed { 3 } else { 0 }));
        assert_eq!((9.0..12.0).contains(&closest), allowed, "{closest:.1} m between them");
        assert!(closest > 5.0, "{closest:.1} m between them");
    }
}

/// A player takes a train over at A and drives it to B, where the AI takes it again, or the player
/// leaves the server on the way.
#[test]
fn a_player_drives_from_stop_to_stop() {
    for leaves in [false, true] {
        let line = Line::new(vec![trip(0.0, vec![stop("A", 0.0, json!({})), stop("B", 5.0, json!({})), stop("C", 9.0, json!({}))])]);
        let mut tr = line.traffic();
        let id = start(&mut tr, 1);
        while tr.trains[&id].state != State::Dwell {
            step(&mut tr);
        }
        assert_eq!(tr.take_over(id, 7), (true, String::new()));
        assert!(!tr.take_over(id, 8).0, "not twice");
        assert!(!tr.hand_back(id, Some(8)), "only the driver");

        // nobody else moves it
        let odo = tr.trains[&id].odo;
        for _ in 0..(5.0 * 60.0 / DT) as usize {
            step(&mut tr);
        }
        let t = &tr.trains[&id];
        assert!(t.odo == odo && t.driver == Some(7), "{:.1} m, was at {odo:.1}, driver {:?}", t.odo, t.driver);

        let mut driver = Driver { id, v: 0.0, doors: t.doors == Doors::Open, door_timer: 0.0 };
        let mut steps = 0;
        while tr.trains[&id].stop_index == 0 || tr.trains[&id].state != State::Dwell {
            driver.step(&mut tr, DT);
            step(&mut tr);
            steps += 1;
            assert!(steps < (10.0 * 60.0 / DT) as usize, "never at B: {:.0} m, {:?}", tr.trains[&id].odo, tr.problems);
            if leaves && tr.trains[&id].odo > odo + 500.0 {
                break;
            }
        }
        let s = &tr.stats;
        assert!(s.player_spads == 0 && s.player_off_route == 0 && s.player_jumps == 0 && s.passed_without_route == 0, "{s}");
        let before = tr.trains[&id].odo;
        if leaves {
            assert!(tr.trains[&id].speed > 5.0, "on the way");
            tr.player_left(7);
        } else {
            assert!((before - odo - 1600.0).abs() < 5.0, "at B after {:.1} m", before - odo);
            assert!(tr.hand_back(id, Some(7)));
        }
        assert_eq!(tr.trains[&id].driver, None);
        let next = if leaves { 1 } else { 2 };
        let arrived = (0..(15.0 * 60.0 / DT) as usize).any(|_| {
            step(&mut tr);
            tr.trains.get(&id).is_some_and(|t| t.stop_index == next && t.state == State::Dwell)
        });
        assert!(arrived, "leaves {leaves}: the AI does not drive on, {:?}", tr.problems);
    }
}

/// excludeDestinations: the signal takes the next route that fits, or none.
#[test]
fn routes_not_for_a_destination() {
    let trip_to = |more: Value| vec![trip(0.0, vec![stop("A", 0.0, more), stop("B", 5.0, json!({})), stop("C", 8.0, json!({}))])];
    let aspect_of = |trips: Vec<Value>, routes: Value| {
        let mut line = Line::new(trips);
        line.routes = routes;
        let mut tr = line.traffic();
        start(&mut tr, 1);
        for _ in 0..(6.0 * 60.0 / DT) as usize {
            for (kind, d) in step(&mut tr) {
                if kind == msg::ROUTE_SET && d.str("signal") == "A1" {
                    return (d.str("aspectRoute").to_string(), d.str("shownAspect").to_string(), d.int("shownSpeed"));
                }
            }
        }
        panic!("no route out of A");
    };
    let routes = |not_for: &str| {
        json!([{ "signal": "L#A1", "name": "fast", "aspect": "Hp1", "excludeDestinations": [not_for] }, { "signal": "L#A1", "name": "slow", "aspect": "Hp2" }])
    };
    let shows = |route: &str, aspect: &str, speed: i64| (route.to_string(), aspect.to_string(), speed);
    let (fast, slow) = (shows("fast", "Hp1", 70), shows("slow", "Hp2", 40));
    assert_eq!(aspect_of(trip_to(json!({})), routes("Bahnhof")), fast);
    assert_eq!(aspect_of(trip_to(json!({})), routes("CITY")), slow, "the last stop's full name, in any case");
    assert_eq!(aspect_of(trip_to(json!({ "pisData": { "customDestinationText": "Zoo" } })), routes("City")), fast);
    let only = json!([{ "signal": "L#A1", "name": "fast", "aspect": "Hp2", "excludeDestinations": ["City"] }]);
    assert_eq!(aspect_of(trip_to(json!({})), only), shows("", "Hp1", 70), "none left: the signal's own aspect");
}

/// Timetable.getDestinationDisplayData, stop by stop.
#[test]
fn destinations() {
    let mut first = trip(0.0, vec![stop("A", 0.0, json!({})), stop("B", 5.0, json!({ "pisData": { "customDestination": { "$station": "C" } } })), stop("C", 8.0, json!({}))]);
    let mut depot = first.clone();
    depot["isServiceRun"] = json!(true);
    first["followupTimetable"] = json!({ "$timetable": 2 });
    let onward = trip(10.0, vec![stop("C", 0.0, json!({})), stop("A", 5.0, json!({}))]);
    let mut closed = first.clone();
    closed["stops"][2]["openDoors"] = json!(false);
    let via = trip(0.0, vec![stop("A", 0.0, json!({ "pisData": { "customDestination": { "$station": "C" }, "customDestinationText": "Ring" } })), stop("B", 5.0, json!({}))]);
    let mut turns = first.clone();
    turns["stops"][2]["turnAround"] = json!(true);
    let data = Line::new(vec![first, onward, depot, closed, via, turns]).data();
    let shown = |ids: &[i64], index: usize| {
        let trips: Vec<_> = ids.iter().map(|id| data.timetables[id].clone()).collect();
        data.destination(&trips, index).unwrap()
    };
    assert_eq!(shown(&[1, 2], 1), "city");
    assert_eq!(shown(&[1, 2], 2), "city", "a destination of its own, that the train stops at");
    assert_eq!(shown(&[1, 2], 3), "anfang", "at its last stop: where the next trip goes, passengers stay on");
    assert_eq!(shown(&[6, 2], 3), "city", "not where the train changes ends");
    assert_eq!(shown(&[1], 3), "city");
    assert_eq!(shown(&[3], 1), "#notinservice");
    assert_eq!(shown(&[4, 2], 2), "bahnhof", "the last stop with open doors; the train doesn't call at C");
    assert_eq!(shown(&[5], 1), "bahnhof", "only for trains that stop at C");
}
