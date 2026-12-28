//! A player's position reports (PLAYER_TRAIN): passed on at once to who is near, with the
//! time they were true at, and used for everyone's TRAIN_STATES. On the real map (skipped
//! without its data).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mp_proto::{msg, Data, Val};
use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::world::traffic::State;
use mp_server::world::{Out, World, TICK};
use mp_server::{dates, maps};

const DRIVER: u16 = 7;
const NEAR: u16 = 8;

/// The world, simulated until a train can be taken over, and the time of its last tick.
fn world() -> Option<(World, Instant, u16)> {
    assert!(!cfg!(no_map_data), "needs map data: mark the test with cfg_attr(no_map_data, ignore)");
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data");
    let map = MapData::load(&maps::find_export("Berlin", &dir)?).unwrap();
    let mut data = GameData::load(&maps::find_data("Berlin", &dir)?).unwrap();
    let off_map = data.mark_off_map(&map);
    let mut w = World::new(Arc::new(map), Arc::new(data), off_map, dates::parse_iso("2026-12-17").unwrap(), 420.0, 1.0, 3, 1);
    let mut now = w.server_start();
    w.update(now);
    for _ in 0..3000 {
        now += Duration::from_secs_f64(TICK);
        w.update(now);
        let found = w
            .traffic
            .trains
            .values()
            .find(|t| t.state == State::Dwell && t.trip().is_some_and(|trip| !trip.hidden && trip.real.len() > t.stop_index + 6))
            .map(|t| t.id);
        if let Some(id) = found {
            assert!(w.request_takeover(DRIVER, id).0);
            return Some((w, now, id));
        }
    }
    panic!("no train at a stop");
}

fn ms(w: &World, now: Instant) -> i64 {
    now.duration_since(w.server_start()).as_millis() as i64
}

fn report(id: u16, at: (i64, f64), speed: f64, accel: f64, time: i64) -> Data {
    Data::new()
        .with("trainId", id)
        .with("segment", at.0)
        .with("distance", at.1)
        .with("speed", speed)
        .with("accel", accel)
        .with("time", time & 0xFFFF_FFFF)
}

/// The train's entry in the next TRAIN_STATES, and the message's serverTime.
fn state(w: &mut World, now: Instant, id: u16) -> (Data, i64) {
    let out: Vec<Out> = w.update(now).expect("a tick");
    out.iter()
        .filter(|o| o.t == msg::TRAIN_STATES)
        .find_map(|o| o.data.list("trains").iter().find(|t| t.int("id") == id as i64).map(|t| (t.clone(), o.data.int("serverTime"))))
        .expect("the train's state")
}

#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn reports_are_passed_on_at_once() {
    let Some((mut w, start, id)) = world() else {
        println!("SKIP: no Berlin data");
        return;
    };
    let front = w.traffic.trains[&id].front;
    let at = |d: f64| (front.0, front.1 + d);
    let tick = Duration::from_secs_f64(TICK);
    let now = start + Duration::from_millis(30);
    let t = ms(&w, now);

    // nobody near: nothing sent, but kept for the states
    assert!(w.player_report(DRIVER, &report(id, at(0.1), 1.0, 0.8, t - 40), now).is_empty(), "nobody near");
    let (s, server_time) = state(&mut w, start + tick, id);
    assert_eq!(server_time, ms(&w, start + tick));
    assert_eq!(s.int("age"), server_time - (t - 40), "the state says when it was true");
    assert!((s.num("distance") - at(0.1).1).abs() < 1e-9 && s.num("speed") == 1.0 && s.num("accel") == 0.8, "{s:?}");

    // a player near: at once, unreliable, only to that one
    w.player_interest(NEAR, &Data::new().with("trains", Val::List(vec![Data::new().with("id", id).with("level", 1)])));
    let now = start + tick + Duration::from_millis(20);
    let t = ms(&w, now);
    let out = w.player_report(DRIVER, &report(id, at(0.3), 1.2, 0.7, t - 25), now);
    assert_eq!(out.len(), 1);
    assert!(out[0].t == msg::TRAIN_MOTION && !out[0].reliable && out[0].to == Some(vec![NEAR]), "{:?}", out[0]);
    assert_eq!(out[0].data.int("time"), t - 25);
    assert!((out[0].data.num("distance") - at(0.3).1).abs() < 1e-9 && out[0].data.num("accel") == 0.7);

    assert!(w.player_report(DRIVER, &report(id, at(0.2), 1.1, 0.7, t - 60), now).is_empty(), "overtaken by a newer one");
    assert!(w.player_report(NEAR, &report(id, at(0.4), 1.1, 0.7, t), now).is_empty(), "not the driver");
    assert!(w.player_report(DRIVER, &report(id, (999_999, 1.0), 1.1, 0.7, t), now).is_empty(), "nowhere near its way");
    let out = w.player_report(DRIVER, &report(id, at(0.4), 1.3, 9.0, t + 5000), now);
    assert_eq!(out[0].data.int("time"), t, "a clock that is ahead: taken as now");
    assert_eq!(out[0].data.num("accel"), 5.0, "limited");
    let later = now + Duration::from_millis(5);
    let out = w.player_report(DRIVER, &report(id, at(0.4), 0.0, -1.0, t - 9000), later);
    assert_eq!(out[0].data.int("time"), t + 5, "an impossible time: taken as now");
    assert_eq!(out[0].data.num("accel"), 0.0, "a standing train does not accelerate");

    // silence: after a second the simulation's own place again
    let (s, _) = state(&mut w, later + Duration::from_millis(1500), id);
    assert_eq!(s.int("age"), 0, "an old report is not repeated");

    // handed back: the AI's train, told as of now
    let now = later + Duration::from_millis(1600);
    let t = ms(&w, now);
    w.player_report(DRIVER, &report(id, at(0.4), 0.0, 0.0, t), now);
    w.hand_back(Some(DRIVER), id);
    let (s, _) = state(&mut w, now + tick, id);
    assert_eq!(s.int("age"), 0);
}

#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn ai_trains_tell_their_acceleration() {
    let Some((mut w, mut now, _)) = world() else {
        println!("SKIP: no Berlin data");
        return;
    };
    for _ in 0..300 {
        now += Duration::from_secs(1); // some traffic first
        w.update(now);
    }
    let tick = Duration::from_secs_f64(TICK);
    let mut last: std::collections::HashMap<i64, (f64, f64)> = Default::default();
    let (mut n, mut good, mut braking) = (0, 0, 0);
    for _ in 0..300 {
        now += tick;
        for o in w.update(now).unwrap().iter().filter(|o| o.t == msg::TRAIN_STATES) {
            let size = mp_proto::encode(o.t, &o.data, None).unwrap().len();
            assert!(size < 1300, "{size} bytes: more than a network packet");
            for t in o.data.list("trains") {
                let (v, a) = (t.num("speed"), t.num("accel"));
                if let Some((v0, a0)) = last.insert(t.int("id"), (v, a)) {
                    if v0 > 0.5 && v > 0.5 {
                        n += 1;
                        good += ((v0 + a0 * TICK - v).abs() < 0.05) as i32;
                        braking += (a < -0.5) as i32;
                    }
                }
            }
        }
    }
    println!("{n} states of moving trains, {good} foretold the next speed, {braking} braking");
    assert!(n > 1000 && braking > 50 && good as f64 > 0.95 * n as f64);
}
