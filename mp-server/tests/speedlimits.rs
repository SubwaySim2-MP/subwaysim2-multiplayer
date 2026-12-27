//! Speed limits of main signals on made-up signals, with probe data as the map export
//! records it (a Berlin-like signal, a Hamburg-like one, an on-sight-only one):
//! the choice of the interlocking route (free targets, vias, `from`, freeUntil), route signal speeds between
//! the probed ones, on-sight caps, the fallback for exports without probe data, and
//! self-block signals (the one-block answer; free blocks counted as the game does in the
//! modes blocks, hp1only and overlap). The same on real traffic: tests/traffic.rs.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::world::routing::{Router, Switches};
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
        self.look_up(sig, path, None)
    }
    fn with(&mut self, sig: &str, aspect: &str, path: &[&str]) -> (Option<f64>, Option<f64>) {
        self.look_up(sig, path, Some(aspect))
    }
    fn look_up(&mut self, sig: &str, path: &[&str], aspect: Option<&str>) -> (Option<f64>, Option<f64>) {
        let sig = self.map.signal(sig).unwrap().clone();
        let path: Vec<usize> = path.iter().map(|id| self.map.signal_index[*id]).collect();
        self.ss.speeds(&sig, 1, &path, aspect, false)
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
    // the aspect of the interlocking route chosen for the signal
    assert_eq!(s.with("D1", "Hp3", &["N"]).0, Some(25.), "Hp3: 25 km/h");
    assert_eq!(s.with("D1", "Hp2", &["C", "N"]).0, Some(40.), "Hp2: 40, the route speed doesn't count");
    assert_eq!(s.with("E1", "Hp4", &["N"]).0, Some(25.), "on sight Hp4: 25");
    assert_eq!(s.with("P1", "Hp2", &["N"]).0, Some(70.), "aspect of the interlocking route missing on the signal: speed based, Hp1 70");
    assert_eq!(s.with("H1", "Hp2", &["N"]).0, Some(80.), "a signal that ignores interlockings: its own speed (H2 80)");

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
    assert_eq!(s.with("G", "Hp2", &["N"]).0, Some(40.), "interlocking aspect: its exported speed");
    assert_eq!(s.speed("B", &["N"]), None, "otherwise no limit");
    assert_eq!(s.speed("B", &["C", "N"]), Some(35.), "or the route signal speed");

    let small = map(vec![main_signal("B", "Z#B", "N", None), main_signal("A", "Y#A", "N", Some(berlin_like())), route_speed("C", 35.)], json!([]));
    let counted = SignalSpeeds::new(small, Some(&gd));
    assert_eq!((counted.unprobed, counted.route_signals), (1, 2), "route signals without probe data are counted");
}

/// The track can have a signal speed of its own (channel SpeedLimit_Signal, 0 for none), in
/// either direction: it counts along the whole route, with the route's own.
#[test]
fn track_signal_speeds() {
    let gd = game(json!([]), Value::Null);
    let shown = |channel: Value, back: Value, before: Option<f64>| {
        let mut a = main_signal("A", "X#A", "B", Some(berlin_like()));
        a["segment"] = json!(1);
        a["distance"] = json!(50.0);
        a["routes"][0]["segments"] = json!([1, 3]);
        a["routes"][0]["targetDistance"] = json!(40.0);
        let mut signals = vec![a, main_signal("B", "X#B", "Z", None)];
        signals.extend(before.map(|v| route_speed("S", v)));
        let segments = json!([
            { "id": 1, "length": 100, "reverse": 2, "next": [3], "channels": { "SpeedLimit_Signal": channel } },
            { "id": 2, "length": 100, "reverse": 1, "next": [] },
            { "id": 3, "length": 100, "reverse": 4, "next": [] },
            { "id": 4, "length": 100, "reverse": 3, "next": [2], "channels": { "SpeedLimit_Signal": back } },
        ]);
        let path: &[&str] = if before.is_some() { &["S", "B"] } else { &["B"] };
        Speeds::new(map(signals, segments), &gd).speed("A", path)
    };
    let from = |at: f64, value: f64| json!({ "start": 0, "changes": [[at, value]] });
    assert_eq!(shown(from(20., 0.), Value::Null, None), Some(70.), "none");
    assert_eq!(shown(from(80., 30.), Value::Null, None), Some(30.), "behind the signal");
    assert_eq!(shown(json!({ "start": 30, "changes": [[20, 0]] }), Value::Null, None), Some(70.), "only before the signal");
    assert_eq!(shown(Value::Null, from(70., 35.), None), Some(35.), "of the other direction");
    assert_eq!(shown(Value::Null, json!({ "start": 35, "changes": [[50, 0]] }), None), Some(70.), "behind the next signal");
    assert_eq!(shown(from(80., 30.), Value::Null, Some(20.)), Some(20.), "the lower one counts");
    assert_eq!(shown(from(80., 30.), Value::Null, Some(60.)), Some(30.), "the lower one counts");
}

/// The route the game always runs on sight, and a train whose stop asks for it.
#[test]
fn on_sight_speeds() {
    let gd = game(json!([{ "signal": "X#I", "name": "i", "aspect": "Hp3" }]), Value::Null);
    let probe = |mut p: Value, shown: Value| {
        p["onSight"] = shown;
        p
    };
    let route = |mut s: Value, shown: Value| {
        s["routes"][0]["onSight"] = shown;
        s
    };
    let h4 = || probe(hamburg_like(), json!(["H4", 20]));
    let m = map(
        vec![
            main_signal("A", "X#A", "N", Some(h4())),
            route(main_signal("B", "X#B", "N", Some(h4())), json!(["H4", 15])),
            route(main_signal("C", "X#C", "N", Some(probe(hamburg_like(), json!(["H1", 0])))), json!(["H1", 0])),
            route(main_signal("I", "X#I", "N", Some(probe(berlin_like(), json!(["Hp4", 15])))), json!(["Hp4", 15])),
            main_signal("O", "X#O", "N", Some(hamburg_like())),
            main_signal("N", "X#N", "Z", None),
        ],
        json!([]),
    );
    let mut s = Speeds::new(m.clone(), &gd);
    let plain = s.speed("O", &["N"]);
    let mut asked = |id: &str| s.ss.speeds(m.signal(id).unwrap(), 1, &[], None, true).0;
    assert_eq!([asked("A"), asked("B")], [Some(20.), Some(20.)], "the stop asks for it");
    assert_eq!([asked("C"), asked("O")], [plain, plain], "it would stay at stop, or an old export: as without");
    assert_eq!(s.speed("A", &["N"]), plain, "not on sight");
    assert_eq!(s.speed("B", &["N"]), Some(15.), "always on sight");
    assert_eq!(s.speed("C", &["N"]), plain, "always on sight, but the signal would stay at stop");
    assert_eq!(s.with("I", "Hp3", &["N"]).0, Some(25.), "the interlocking gives the aspect");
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
    assert_eq!(s.with("Q2", "Hp1", &["N"]), (Some(70.), Some(70.)), "an interlocking route: no self-block aspect");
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

/// The aspect a signal takes is that of the first interlocking route whose target is free,
/// also when the train goes elsewhere.
#[test]
fn interlocking_choice() {
    //            /-> 3 (siding, marker "Gl5" at 50)
    // 1 (D1) -> 2 -> 4 (marker "Way" at 50) -> 5 -> 6 (marker "Far" at 50)
    let segments = json!([
        { "id": 1, "length": 100.0, "next": [2] }, { "id": 2, "length": 100.0, "next": [3, 4] },
        { "id": 3, "length": 100.0, "next": [] }, { "id": 4, "length": 100.0, "next": [5], "reverse": 14 },
        { "id": 14, "length": 100.0, "next": [], "reverse": 4 },
        { "id": 5, "length": 600.0, "next": [6] }, { "id": 6, "length": 100.0, "next": [] },
    ]);
    let at = |mut s: Value, seg: i64, distance: f64| {
        s["segment"] = json!(seg);
        s["distance"] = json!(distance);
        s
    };
    let m = map(
        vec![
            at(main_signal("D1", "X#D1", "A1", None), 1, 10.),
            at(main_signal("E1", "X#E1", "A1", None), 1, 20.),
            at(main_signal("U1", "X#U1", "A1", None), 1, 30.),
            at(main_signal("V1", "X#V1", "A1", None), 1, 40.),
            at(marker("V", "W1"), 2, 50.),
            at(marker("M5", "Gl5"), 3, 50.),
            at(marker("W", "Way"), 14, 50.), // placed on the other direction's track
            at(marker("F", "Far"), 6, 50.),
        ],
        segments,
    );
    let mut gd = game(
        json!([
            { "signal": "X#D1", "name": "d1-way", "target": "Way", "aspect": "Hp1" },
            { "signal": "X#D1", "name": "d1-5", "target": "Gl5", "aspect": "Hp3" },
            { "signal": "X#D1", "name": "d1", "aspect": "Hp2" },
            { "signal": "X#E1", "name": "e1-k", "from": ["X#K2"], "aspect": "Hp3" },
            { "signal": "X#E1", "name": "e1", "aspect": "Hp1" },
            { "signal": "X#U1", "freeUntil": "Far", "aspect": "Hp1" },
            { "signal": "X#U1", "name": "u1", "aspect": "Hp2" },
            { "signal": "X#V1", "name": "v1-no", "target": "Way", "via": ["Gl5"], "aspect": "Hp1" },
            { "signal": "X#V1", "name": "v1-way", "target": "Way", "via": ["W1"], "aspect": "Hp2" }
        ]),
        Value::Null,
    );
    gd.interlocking_upgrades.insert("Il".into());
    let router = Router::new(m.clone());
    let ss = SignalSpeeds::new(m.clone(), Some(&gd));
    // `taken`: segments other trains are on
    let choose_at = |to: i64, sig: &str, taken: &[i64], from: &[&str], authority: f64| {
        let mut switches = Switches::new(m.clone());
        switches.set_path(&[2, to]);
        let from: Vec<String> = from.iter().map(|s| s.to_string()).collect();
        let free = |pieces: &[(i64, f64, f64)]| {
            !pieces.iter().any(|p| taken.iter().any(|&t| router.canonical(t, 0.).0 == p.0))
        };
        ss.choose(&router, &switches, m.signal(sig).unwrap(), &from, None, authority, &free).map(|c| c.route)
    };
    let choose = |sig: &str, taken: &[i64], from: &[&str], authority: f64| choose_at(4, sig, taken, from, authority);
    let some = |s: &str| Some(s.to_string());
    assert_eq!(choose("D1", &[], &[], 190.), some("d1-way"), "the way on is free: Hp1, though the train's route ends before");
    assert_eq!(choose("D1", &[4], &[], 190.), some("d1"), "the way on taken; the switch doesn't lead to the siding");
    assert_eq!(choose_at(3, "D1", &[], &[], 190.), some("d1-5"), "the switch still set to the siding: its aspect");
    assert_eq!(choose_at(3, "D1", &[3], &[], 190.), some("d1"), "and the siding taken: the route without a target");
    assert_eq!(choose("D1", &[5], &[], 190.), some("d1-way"), "a train beyond the target doesn't matter");
    assert_eq!(choose("E1", &[], &["X#A1", "X#K2"], 190.), some("e1-k"), "`from` a signal passed before");
    assert_eq!(choose("E1", &[], &["X#A1"], 190.), some("e1"));
    assert_eq!(choose("U1", &[], &[], 190.), some("X#U1-Hp1"), "nameless routes are named as the game does");
    assert_eq!(choose("U1", &[6], &[], 190.), some("X#U1-Hp1"), "freeUntil over 500 m past the train's routes: not asked");
    assert_eq!(choose("U1", &[6], &[], 700.), some("u1"), "freeUntil taken");
    assert_eq!(choose("V1", &[], &[], 190.), some("v1-way"), "the vias must be on the way");
    assert_eq!(choose("V", &[], &[], 190.), None, "no interlocking routes");
    assert!(ss.choose(&router, &Switches::new(m.clone()), m.signal("D1").unwrap(), &[], None, 190., &|_| true).unwrap().upgrade);
}

/// The exported switch states, and what setting a route does to them.
#[test]
fn switches() {
    // 1 -> 2 -> 3 or 4, all with their other direction (11, 12, 13, 14)
    let v = json!({ "format": "SWS2_Multiplayer.map", "version": 1, "mapName": "Test", "signals": [], "stations": [],
        "switchStates": { "12": 4 }, "segments": [
        { "id": 1, "length": 100.0, "next": [2], "reverse": 11 }, { "id": 11, "length": 100.0, "next": [], "reverse": 1 },
        { "id": 2, "length": 100.0, "next": [3, 4], "reverse": 12 }, { "id": 12, "length": 100.0, "next": [11], "reverse": 2 },
        { "id": 3, "length": 100.0, "next": [], "reverse": 13 }, { "id": 13, "length": 100.0, "next": [12], "reverse": 3 },
        { "id": 4, "length": 100.0, "next": [], "reverse": 14 }, { "id": 14, "length": 100.0, "next": [12], "reverse": 4 },
    ] });
    let mut s = Switches::new(Arc::new(MapData::from_value(&v, "test".into()).unwrap()));
    assert_eq!(s.next(2), Some(4), "named by the other direction of the segment before the switch");
    assert_eq!(s.way((1, 10.), (4, 30.), 100), Some((220., vec![1, 2, 4])));
    assert_eq!(s.way((1, 10.), (3, 30.), 100), None, "not where the switch leads");
    assert_eq!(s.way((1, 10.), (4, 30.), 1), None, "too many segments");
    assert_eq!(s.way((1, 10.), (1, 5.), 100), None, "behind the start");
    s.set_path(&[1, 2, 3]);
    assert_eq!(s.next(2), Some(3), "set by a route over it");
    s.set_path(&[14, 12, 11]);
    assert_eq!(s.next(2), Some(4), "also by one from the other side");
}
