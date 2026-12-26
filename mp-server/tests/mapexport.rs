//! The map loader on what the export mod writes: tests/test_mapexport.py runs the
//! mod's real export scripts on a small fake track network and then this test on the
//! file (MP_MAP_EXPORT); without it, on the copy it keeps in tests/data.
//!
//! Fake network (metres): seg 1: A -> B, 100 m, switch at B to 2 or 3; seg 2: B -> C, 50 m;
//! seg 3: B -> D, 80 m. Reverse directions are 101, 102, 103.

use std::path::PathBuf;

use mp_server::mapdata::MapData;

fn export_path() -> PathBuf {
    std::env::var_os("MP_MAP_EXPORT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/MP_Map_Berlin_Test.lua"))
}

#[test]
fn loads_and_queries_the_export() {
    let m = MapData::load(&export_path()).unwrap();
    println!("{}", m.summary());
    assert_eq!(m.map_name, "Berlin Test");
    let mut ids: Vec<i64> = m.segments.keys().copied().collect();
    ids.sort();
    assert_eq!(ids, [1, 2, 3, 101, 102, 103], "reverse segments were added");
    assert!(m.validate().is_empty(), "network is consistent: {:?}", m.validate());
    assert!(m.segments[&1].is_switch() && m.segments[&1].next == [2, 3], "switch successors");
    assert_eq!(m.segments[&1].reverse, Some(101));

    // geometry: both directions of a segment are the same track
    for (seg, reverse) in [(1, 101), (2, 102), (3, 103)] {
        let len = m.segments[&seg].length;
        for d in [0.0, len * 0.3, len] {
            let (a, b) = (m.position(seg, d).expect("geometry"), m.position(reverse, len - d).expect("geometry"));
            assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 0.01, "segment {seg} at {d}: {a:?} {b:?}");
        }
    }
    let (end, start) = (m.position(1, 100.0).unwrap(), m.position(2, 0.0).unwrap());
    assert!((end[0] - start[0]).hypot(end[1] - start[1]) < 0.01, "segments join: {end:?} {start:?}");

    // speed limits (traffic.rs: the SpeedLimit channel; > 0 only)
    let limit = |seg: i64, channel: &str, d: f64| m.segments[&seg].channels.get(channel).and_then(|c| c.at(d)).filter(|v| *v > 0.0);
    assert_eq!((limit(1, "SpeedLimit", 10.0), limit(1, "SpeedLimit", 50.0)), (Some(60.0), Some(40.0)), "sign channel incl. string value");
    assert_eq!(limit(1, "SpeedLimit_Signal", 95.0), Some(25.0), "signal channel");
    assert_eq!((limit(101, "SpeedLimit", 70.0), limit(101, "SpeedLimit", 10.0)), (Some(60.0), Some(40.0)), "reverse direction has its own channel");
    assert_eq!(limit(2, "SpeedLimit", 10.0), None, "0 means no limit");

    // signals
    let a = m.signal("Sig_A").unwrap();
    assert!(a.cls.as_deref() == Some("MainSignal") && a.routes.len() == 2, "signal with routes");
    assert!(a.routes[1].target.as_deref() == Some("Sig_D") && a.routes[1].shunting, "route target and shunting flag");
    let lf = m.signal("Lf_1").unwrap();
    assert!(lf.speed_limit == Some(40.0) && lf.is_speed_sign(), "speed limit signal (type Sign)");
    assert!(lf.immediate_limit && lf.supersedes_limits && !a.immediate_limit, "how its limit takes effect");
    let along: Vec<&str> = m.signals_by_segment[&1].iter().map(|&i| m.signals[i].id.as_str()).collect();
    assert_eq!(along, ["Sig_A", "Lf_1"], "signals sorted along the segment");

    // route speed probe
    let rs = a.route_speeds.as_ref().expect("probe data");
    assert_eq!(rs.free, Some(("Hp1".to_string(), Some(70.0))), "no route speed: Hp1 70");
    let row = |v: f64| rs.speeds.iter().find(|r| r.0 == v).map(|r| (r.1.as_str(), r.2));
    assert_eq!(
        [row(25.0), row(30.0), row(40.0), row(45.0)],
        [Some(("Hp3", Some(25.0))), Some(("Hp2", Some(30.0))), Some(("Hp2", Some(40.0))), Some(("Hp1", Some(45.0)))],
        "by route speed: aspect and the speed passed on"
    );
    for (aspect, v) in [("Hp1", 70.0), ("Hp2", 40.0), ("Hp3", 25.0), ("Hp4", 25.0)] {
        assert_eq!(rs.interlocking_limit(aspect), Some(Some(v)), "interlocking aspect {aspect}");
    }
    assert_eq!(rs.on_sight, Some(("Hp4".to_string(), Some(25.0))), "for a train on sight");
    assert_eq!([&a.routes[0].on_sight, &a.routes[1].on_sight], [&None, &Some(("Hp4".to_string(), Some(15.0)))], "the route that always is");
    assert!(rs.one_block.is_none(), "no self-block answers for a signal without self-block");

    // stations and stop points
    let st = &m.stations["Xs"];
    assert_eq!(st.name_full.as_deref(), Some("Teststraße \"Nord\""));
    let p1 = st.platform("1").unwrap();
    assert_eq!(p1.segments, [1, 2], "station and platform");
    assert_eq!(
        [p1.stop_point(1, Some(50.0)), p1.stop_point(1, Some(60.4)), p1.stop_point(1, Some(61.0))],
        [Some((2, 10.0)), Some((2, 10.0)), Some((2, 30.0))],
        "stop points: a short train stops at its stop board, a long one at the aim point"
    );
    assert_eq!([p1.stop_point(1, Some(5.0)), p1.stop_point(1, Some(400.0))], [Some((2, 10.0)), Some((2, 30.0))], "lengths outside the probed range: the nearest");
    assert_eq!(p1.stop_point(1, None), Some((2, 30.0)), "no length: the aim point");
    assert_eq!(p1.stop_point(2, Some(50.0)), Some((101, 10.0)), "the other direction");
    assert!(p1.stop_points[1].is_none(), "no stop boards that way: the aim point");
}
