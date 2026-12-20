//! Speed limits of main signals on made-up signals, with probe data as the map export
//! records it (a Berlin-like signal, a Hamburg-like one, an on-sight-only one):
//! interlocking route order, targets and vias on the path, route signal speeds between
//! the probed ones, on-sight caps, the fallback for exports without probe data, and
//! self-block signals (the one-block answer; free blocks counted as the game does in the
//! modes blocks, hp1only and overlap). The same on real traffic: tests/traffic.rs.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::world::routing::Router;
use mp_server::world::selfblock::{Occupancy, SelfBlock};
use mp_server::world::signalspeed::SignalSpeeds;

const GRID: [f64; 18] = [10., 15., 20., 25., 30., 35., 40., 45., 50., 55., 60., 65., 70., 75., 80., 90., 100., 120.];

/// Berlin modular signal with Hp1-Hp4 (getBestAspectForSpeed: up to 25 Hp4, up to 40 Hp2,
/// else Hp1; the route speed is passed on).
fn berlin_like() -> Value {
    let rows: Vec<Value> = GRID.iter().map(|&v| json!([v, if v <= 25. { "Hp4" } else if v <= 40. { "Hp2" } else { "Hp1" }, v])).collect();
    json!({ "free": ["Hp1", 70], "speeds": rows, "interlocking": { "Hp1": 70, "Hp2": 40, "Hp3": 25, "Hp4": 25 } })
}

/// HHA_MainSignal: always H2 (80), the route speed passed on.
fn hamburg_like() -> Value {
    json!({ "free": ["H2", 80], "speeds": GRID.iter().map(|&v| json!([v, "H2", v])).collect::<Vec<_>>() })
}

/// Only an on-sight aspect (25): the route speed is capped at 25.
fn on_sight_only() -> Value {
    json!({ "free": ["Hp4", 25], "speeds": GRID.iter().map(|&v| json!([v, "Hp4", v.min(25.)])).collect::<Vec<_>>() })
}

fn main_signal(id: &str, name: &str, target: &str, probe: Option<Value>) -> Value {
    let mut s = json!({ "id": id, "name": name, "class": "MainSignal", "routes": [{ "target": target }] });
    if let Some(p) = probe {
        s["routeSpeeds"] = p;
    }
    s
}

fn marker(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "class": "InterlockingMarker" })
}

fn route_speed(id: &str, speed: f64) -> Value {
    json!({ "id": id, "name": "Signal", "class": "SignalDataContainer", "signalSpeedLimit": speed })
}

fn map(signals: Vec<Value>, segments: Value) -> Arc<MapData> {
    let v = json!({ "format": "SWS2_Multiplayer.map", "version": 1, "mapName": "Test",
                    "segments": segments, "signals": signals, "stations": [] });
    Arc::new(MapData::from_value(&v, "test".into()).unwrap())
}

fn game(routes: Value, system: Value) -> GameData {
    let v = json!({ "format": "SWS2_Multiplayer.gamedata", "version": 1, "mapName": "Test",
                    "timetables": {}, "interlockings": { "Il": { "routes": routes } }, "interlockingSystem": system });
    GameData::from_value(&v, "test".into()).unwrap()
}

struct Speeds {
    map: Arc<MapData>,
    ss: SignalSpeeds,
}

impl Speeds {
    fn new(map: Arc<MapData>, gd: &GameData) -> Self {
        Self { ss: SignalSpeeds::new(map.clone(), Some(gd)), map }
    }
    fn both(&mut self, sig: &str, path: &[&str]) -> (Option<f64>, Option<f64>) {
        let sig = self.map.signal(sig).unwrap().clone();
        let path: Vec<usize> = path.iter().map(|id| self.map.signal_index[*id]).collect();
        self.ss.speeds(&sig, 1, &path)
    }
    fn speed(&mut self, sig: &str, path: &[&str]) -> Option<f64> {
        self.both(sig, path).0
    }
}

#[test]
fn route_speeds() {
    let gd = game(
        json!([
            { "signal": "X#D1", "name": "d1-5", "target": "X Gl5a", "aspect": "Hp3" },
            { "signal": "X#D1", "name": "d1-6", "target": "X Gl6a", "via": ["X W1"], "aspect": "Hp3" },
            { "signal": "X#D1", "name": "d1-f", "target": "X#N1", "from": ["X#A1"], "aspect": "Hp4" },
            { "signal": "X#D1", "name": "d1", "aspect": "Hp2" },
            { "signal": "X#E1", "name": "e1", "aspect": "Hp4" },
            { "signal": "X#P1", "name": "p1", "aspect": "Hp2" },
            { "signal": "X#H1", "name": "h1", "aspect": "Hp2" }
        ]),
        Value::Null,
    );
    let p1_probe = json!({ "free": ["Hp1", 70], "speeds": GRID.iter().map(|&v| json!([v, "Hp1", v])).collect::<Vec<_>>(),
                            "interlocking": { "Hp1": 70 } });
    let mut shunting = route_speed("S", 15.);
    shunting["shuntingOnly"] = json!(true);
    let mut old = json!({ "id": "G", "name": "X#D1", "class": "MainSignal", "routes": [{ "target": "N" }] });
    old["aspects"] = json!({ "Hp2": { "speed": 40, "type": 1 } });
    let m = map(
        vec![
            main_signal("D1", "X#D1", "N", Some(berlin_like())),
            marker("M5", "X Gl5a"),
            marker("M6", "X Gl6a"),
            marker("V", "X W1"),
            main_signal("N", "X#N1", "Z", None),
            main_signal("E1", "X#E1", "N", Some(berlin_like())),
            main_signal("P1", "X#P1", "N", Some(p1_probe)),
            main_signal("H1", "X#H1", "N", Some(hamburg_like())),
            main_signal("A", "Y#A", "N", Some(berlin_like())),
            route_speed("C", 35.),
            route_speed("C2", 15.),
            route_speed("C3", 40.),
            route_speed("C4", 27.),
            route_speed("C5", 150.),
            route_speed("C6", 32.),
            shunting,
            main_signal("O", "Y#O", "N", Some(on_sight_only())),
            main_signal("HH", "Z#HH", "N", Some(hamburg_like())),
            old,
            main_signal("B", "Z#B", "N", None),
        ],
        json!([]),
    );
    let mut s = Speeds::new(m, &gd);

    // signal speed of a route
    assert_eq!(s.speed("D1", &["M5", "N"]), Some(25.), "first route whose target is on the path: Hp3, 25 km/h");
    assert_eq!(s.speed("D1", &["M6", "N"]), Some(40.), "target there but not its via: next route, Hp2 40");
    assert_eq!(s.speed("D1", &["V", "M6", "N"]), Some(25.), "via then target: Hp3");
    assert_eq!(s.speed("D1", &["N"]), Some(40.), "routes with `from` are skipped; route without target: Hp2");
    assert_eq!(s.speed("E1", &["N"]), Some(25.), "on sight Hp4: 25");
    assert_eq!(s.speed("P1", &["N"]), Some(70.), "aspect of the interlocking route missing on the signal: speed based, Hp1 70");
    assert_eq!(s.speed("H1", &["N"]), Some(80.), "a signal that ignores interlockings: its own speed (H2 80)");

    // route signal speeds
    assert_eq!(s.speed("A", &["N"]), Some(70.), "no route speed: Hp1, 70");
    assert_eq!(s.speed("A", &["C", "N"]), Some(35.), "route signal speed 35 (Hp2 shown, the signal speed counts)");
    assert_eq!(s.speed("A", &["C4", "N"]), Some(27.), "a speed between probed ones: passed on like the next higher one");
    assert_eq!(s.speed("A", &["C", "N", "C2"]), Some(35.), "only the route section up to the target counts");
    assert_eq!(s.speed("A", &["S", "N"]), Some(70.), "shunting-only data ignored");
    assert_eq!(s.speed("A", &["C5", "N"]), Some(150.), "above the probed range: passed on like the highest");
    assert_eq!(s.speed("O", &["C3", "N"]), Some(25.), "on sight aspect caps the signal speed");
    assert_eq!(s.speed("O", &["C6", "N"]), Some(25.), "on sight aspect caps the signal speed (32)");
    assert_eq!(s.speed("HH", &["N"]), Some(80.), "Hamburg-like: H2 80");
    assert_eq!(s.speed("HH", &["C", "N"]), Some(35.), "Hamburg-like: the route speed");

    // exports without probe data
    assert_eq!(s.speed("G", &["N"]), Some(40.), "interlocking aspect: its exported speed");
    assert_eq!(s.speed("B", &["N"]), None, "otherwise no limit");
    assert_eq!(s.speed("B", &["C", "N"]), Some(35.), "or the route signal speed");

    let small = map(vec![main_signal("B", "Z#B", "N", None), main_signal("A", "Y#A", "N", Some(berlin_like())), route_speed("C", 35.)], json!([]));
    let counted = SignalSpeeds::new(small, Some(&gd));
    assert_eq!((counted.unprobed, counted.route_signals), (1, 2), "route signals without probe data are counted");
}

#[test]
fn self_block_speeds() {
    let gd = game(json!([{ "signal": "Q#I1", "name": "i1", "aspect": "Hp1" }]), Value::Null);
    let mut probe = json!({ "free": ["Hp1", 70], "speeds": GRID.iter().map(|&v| json!([v, "Hp1", v.min(70.)])).collect::<Vec<_>>(),
                            "interlocking": { "Hp1": 70 } });
    probe["oneBlock"] = json!({ "free": ["Hp2", 40], "speeds": GRID.iter().map(|&v| json!([v, "Hp2", v.min(40.)])).collect::<Vec<_>>() });
    let auto = |id: &str, name: &str, auto: bool| {
        let mut s = main_signal(id, name, "N", Some(probe.clone()));
        s["autoBlock"] = json!(auto);
        s
    };
    let m = map(
        vec![auto("Q", "Q#A1", true), auto("Q2", "Q#I1", true), auto("Q3", "Q#A3", false), main_signal("N", "Q#N", "Z", None), route_speed("C", 35.)],
        json!([]),
    );
    let mut s = Speeds::new(m, &gd);
    assert_eq!(s.both("Q", &["N"]), (Some(70.), Some(40.)), "one free block: the oneBlock answer (Hp2 40), else Hp1 70");
    assert_eq!(s.both("Q", &["C", "N"]), (Some(35.), Some(35.)), "with a route speed below both: the same speed");
    assert_eq!(s.both("Q2", &["N"]), (Some(70.), Some(70.)), "an interlocking route: no self-block aspect");
    assert_eq!(s.both("Q3", &["N"]), (Some(70.), Some(70.)), "a signal the game does not run as self-block: one speed");
}

#[test]
fn self_block_free_blocks() {
    // straight track 1 -> 2 -> 3 -> 4 -> 5, 100 m each; A blocks to B, B to C, C to D
    let segments: Vec<Value> = (1..=5).map(|i| json!({ "id": i, "length": 100.0, "next": if i < 5 { vec![i + 1] } else { vec![] } })).collect();
    let block = |id: &str, segs: [i64; 2], target: &str, auto: bool, seg: i64, routes: usize| {
        let r = json!({ "segments": segs, "target": target, "targetDistance": 10.0, "shunting": false });
        json!({ "id": id, "name": format!("S#{id}"), "class": "MainSignal", "routes": vec![r; routes],
                "autoBlock": auto, "segment": seg, "distance": 10.0 })
    };
    let m = map(
        vec![
            block("A", [1, 2], "B", true, 1, 1),
            block("B", [2, 3], "C", true, 2, 1),
            block("C", [3, 4], "D", false, 3, 1),
            block("T", [1, 2], "B", true, 1, 2),
        ],
        Value::Array(segments),
    );
    let router = Router::new(m.clone());
    let occ = |items: &[(i64, f64, f64, u16)]| -> Occupancy {
        let mut o: Occupancy = HashMap::new();
        for &(seg, lo, hi, id) in items {
            o.entry(seg).or_default().push((lo, hi, id));
        }
        o
    };
    let blocks = |sig: &str, locked: &[(i64, f64, f64, u16)], occupied: &[(i64, f64, f64, u16)], modes: Value| -> u32 {
        let system = json!({ "autoBlock": { "enabled": true, "overlapLength": 150, "signals": modes } });
        let sb = SelfBlock::new(m.clone(), &system);
        let mut all = locked.to_vec();
        all.extend_from_slice(occupied); // where a train is, it holds the track too
        sb.free_blocks(&router, m.signal(sig).unwrap(), 1, &occ(&all), &occ(occupied))
    };
    let none = json!({});
    assert_eq!(blocks("A", &[], &[], none.clone()), 2, "all free: 2 blocks");
    assert_eq!(blocks("A", &[(2, 50., 60., 9)], &[], none.clone()), 1, "the next self-block section held by another train: 1 block");
    assert_eq!(blocks("A", &[(2, 50., 60., 1)], &[], none.clone()), 2, "held by the train itself: still free");
    assert_eq!(blocks("A", &[(1, 50., 60., 9)], &[], none.clone()), 1, "own section held: at least 1 (max(0, 1))");
    assert_eq!(blocks("A", &[], &[(3, 50., 60., 9)], none.clone()), 1, "a train in the next section's overlap: 1 block");
    assert_eq!(blocks("A", &[(3, 50., 60., 9)], &[], none.clone()), 2, "the overlap only counts trains there, not authority");
    assert_eq!(blocks("A", &[], &[(5, 50., 60., 9)], none.clone()), 2, "beyond the overlap: free");
    assert_eq!(blocks("B", &[(3, 50., 60., 9)], &[], none.clone()), 2, "the next signal is no self-block signal: 2 blocks");
    assert_eq!(blocks("A", &[(2, 50., 60., 9)], &[], json!({ "S#A": { "mode": "hp1only" } })), 2, "hp1only: always 2");
    let ov = json!({ "S#A": { "mode": "overlap", "hp2Overlap": 75, "hp1Overlap": 100 } });
    assert_eq!(blocks("A", &[], &[], ov.clone()), 2, "overlap mode, all free: 2");
    assert_eq!(blocks("A", &[], &[(2, 98., 99., 9)], ov.clone()), 1, "overlap mode, a train within hp1Overlap: 1");
    assert_eq!(blocks("A", &[(2, 50., 60., 9)], &[], ov), 2, "overlap mode ignores the next section");
    assert_eq!(blocks("T", &[], &[], none), 1, "two departing routes: no block route, 1");
}
