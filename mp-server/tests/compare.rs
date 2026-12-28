//! `compare`: finds what is planted, names the place, and nothing else.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use mp_server::compare::{compare, Report};
use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::maps;
use mp_server::recording::{parts_of, Event, Header, Record, Recording, NONE};
use mp_server::world::recorder::simulate;

const S: f64 = 1.0 / 60.0;

/// One train per trip, every ten minutes from A over M to B, 60 km/h between the stops.
struct Line {
    trips: usize,
    /// s at M
    stands: f64,
    /// km/h between the stops
    speed: f64,
    platform: &'static str,
    aspect: &'static str,
    signal_limit: f64,
    sign_limit: f64,
    /// s before the train passes
    clears: f64,
    /// m
    stops_at: f64,
    length: f64,
}

const LINE: Line = Line { trips: 6, stands: 30.0, speed: 60.0, platform: "M/1", aspect: "Hp1", signal_limit: NONE, sign_limit: 60.0, clears: 40.0, stops_at: 500.0, length: 100.0 };

fn header() -> Header {
    Header { map: "X".into(), day: 20000, session_start: 360.0, from: 360.0, density: 3, savegame: false }
}

/// `late`: trains run this much later, s, to show that being late is no difference.
fn recording(line: &Line, late: f64) -> Recording {
    let mut records = Vec::new();
    for n in 0..line.trips {
        let (train, start) = (n as u32 + 1, 365.0 + 10.0 * n as f64);
        let trip = format!("24-10-04_A:{:04}_B:{:04}", start, start + 5.0);
        let mut t = start - 1.0 + late * S;
        let mut add = |t: f64, event: Event| records.push(Record { t, train, trip: trip.clone(), event });
        add(t, Event::On { stop: 1, platform: "A/1".into(), length: line.length, at: (1, 100.0) });
        add(t, Event::Arrive { stop: 1, platform: "A/1".into(), at: (1, 100.0) });
        add(t, Event::Limits { at: (1, 100.0), limits: [NONE, line.sign_limit, NONE, 80.0, 70.0], bodiless: false });
        t = start + late * S;
        add(t - line.clears * S, Event::Route { signal: "S1".into(), target: "S2".into(), aspect: line.aspect.into(), speed: line.signal_limit });
        for (segment, from, to, stop, platform) in [(1, 100.0, line.stops_at, 2, line.platform), (2, 0.0, 600.0, 3, "B/1")] {
            add(t, Event::Depart { stop: stop - 1 });
            let mut at = from;
            while at < to {
                add(t, Event::At { at: (segment, at), speed: line.speed, bodiless: false });
                if segment == 1 && at == from {
                    add(t, Event::Pass { signal: "S1".into(), aspect: line.aspect.into(), speed: line.signal_limit });
                }
                at += line.speed / 3.6 * 5.0;
                t += 5.0 * S;
            }
            add(t, Event::Arrive { stop, platform: platform.into(), at: (segment, to) });
            t += line.stands * S;
        }
        add(t, Event::Off);
    }
    records.sort_by(|a, b| a.t.total_cmp(&b.t));
    Recording { header: header(), records, to: 365.0 + 10.0 * line.trips as f64 }
}

fn report(line: &Line) -> Report {
    let others = [recording(&LINE, 0.0), recording(&LINE, 4.0)];
    compare(&recording(line, 25.0), &others, &HashSet::new(), None)
}

/// (section, what) of every difference.
fn found(report: &Report) -> Vec<(&str, &str)> {
    report.sections.iter().flat_map(|s| s.groups.values().map(|g| (s.title, g.what.as_str()))).collect()
}

/// The planted fault is the only thing reported, on every train.
fn expect(line: Line, section: &str, what: &str) {
    let report = report(&line);
    assert_eq!(found(&report), [(section, what)], "{}", report.text(20, true, None));
    let s = report.sections.iter().find(|s| s.title == section).unwrap();
    assert!(s.differences() >= line.trips, "on every train: {}", report.text(20, true, None));
}

#[test]
fn late_trains_are_no_difference() {
    let report = report(&LINE);
    assert_eq!(found(&report), [], "{}", report.text(20, true, None));
    let empty: Vec<&str> = report.sections.iter().filter(|s| s.compared == 0).map(|s| s.title).collect();
    assert_eq!(empty, ["Which trip a train runs next", "Time from stop to stop, trains without bodies (s)"], "all the rest was compared");
}

#[test]
fn planted_differences_are_found_where_they_are() {
    expect(Line { platform: "M/2", ..LINE }, "Platforms", "M/2 instead of M/1");
    expect(Line { stands: 50.0, ..LINE }, "Time at stops (s)", "M/1 longer");
    expect(Line { aspect: "Hp2", ..LINE }, "Aspects of passed signals", "S1: Hp2 instead of Hp1");
    expect(Line { signal_limit: 40.0, ..LINE }, "Speeds of passed signals (km/h)", "S1: 40 instead of none");
    expect(Line { clears: 20.0, ..LINE }, "How long before the train a signal clears (s)", "S1 later");
    expect(Line { length: 80.0, ..LINE }, "Lengths of the trains (m)", "A -> B: 80 instead of 100");
    let limit = report(&Line { sign_limit: 50.0, ..LINE });
    assert_eq!(found(&limit), [1, 2].map(|n| ("Speed limits on the way (km/h)", if n == 1 { "sign on segment 1: 50 instead of 60" } else { "sign on segment 2: 50 instead of 60" })));
    let place = report(&Line { stops_at: 510.0, ..LINE });
    assert_eq!(found(&place), [("Where trains stop (m)", "M/1")]);
    let slow = report(&Line { speed: 36.0, ..LINE });
    let sections: HashSet<&str> = found(&slow).iter().map(|x| x.0).collect();
    assert_eq!(sections, HashSet::from(["Time from stop to stop (s)", "Speeds on the way (km/h)"]), "{}", slow.text(20, true, None));
}

#[test]
fn missing_and_additional_trips() {
    let mut one = recording(&LINE, 0.0);
    let (gone, refused) = ("24-10-04_A:0375_B:0380", "a train stands there");
    one.records.retain(|r| r.trip != gone);
    one.records.push(Record { t: 374.0, train: 0, trip: gone.into(), event: Event::Fail { stop: 1, platform: "A/1".into(), reason: refused.into() } });
    let whole = recording(&LINE, 0.0);
    let missing = compare(&one, std::slice::from_ref(&whole), &HashSet::new(), None);
    assert_eq!(found(&missing), [("Trips that run", "missing in the first recording, from A/1")]);
    assert!(missing.sections[0].groups.values().next().unwrap().cases[0].contains(refused), "with the game's reason");
    let more = compare(&whole, &[one], &HashSet::new(), None);
    assert_eq!(found(&more), [("Trips that run", "only in the first recording, from A/1")]);
}

#[test]
fn a_player_s_train_is_left_out() {
    let mut one = recording(&Line { stands: 200.0, ..LINE }, 0.0);
    for n in 1..=LINE.trips as u32 {
        let r = one.records.iter().find(|r| r.train == n).unwrap().clone();
        one.records.push(Record { event: Event::Player, ..r });
    }
    let report = compare(&one, &[recording(&LINE, 0.0)], &HashSet::new(), None);
    assert_eq!(found(&report), []);
    assert_eq!(report.notes, ["6 trips left out: a player drove them"]);
}

#[test]
fn reads_what_the_export_mod_writes() {
    let path = std::env::var_os("MP_RECORDING").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/MP_Record_Berlin_Test_20261224_200001_001.lua")
    });
    let parts = parts_of(&path).unwrap();
    assert_eq!(parts.len(), 2);
    let r = Recording::load(&parts).unwrap();
    assert_eq!((r.header.map.as_str(), r.header.session_start, r.header.density, r.header.savegame), ("Berlin Test", 360.0, 3, false));
    assert!((r.to - 365.5).abs() < 0.01, "to its end: {}", r.to);
    let count = |f: fn(&Event) -> bool| r.records.iter().filter(|r| f(&r.event)).count();
    assert_eq!(count(|e| matches!(e, Event::On { .. })), 2);
    assert_eq!(count(|e| matches!(e, Event::Fail { stop: 1, .. })), 1);
    assert_eq!(count(|e| matches!(e, Event::Arrive { .. })), 4);
    assert_eq!(count(|e| matches!(e, Event::Route { speed, .. } if *speed == 40.0)), 1);
    assert_eq!(count(|e| matches!(e, Event::Limits { limits, bodiless: true, .. } if limits[4] == 70.0)), 1);
    assert_eq!(count(|e| matches!(e, Event::Player)), 1);
    let report = compare(&r, std::slice::from_ref(&r), &HashSet::new(), None);
    assert_eq!(found(&report), [], "like itself");
}

/// Skipped without the map files. Over midnight, where the trips' dates change.
#[test]
#[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
fn the_server_s_own_traffic_is_like_itself() {
    let dir = std::env::var_os("MP_DATA_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data"));
    let (Some(map), Some(data)) = (maps::find_export("Hamburg", &dir), maps::find_data("Hamburg", &dir)) else {
        println!("skipped: no map files of Hamburg");
        return;
    };
    let map = Arc::new(MapData::load(&map).unwrap());
    let mut game = GameData::load(&data).unwrap();
    let off_map = game.mark_off_map(&map);
    let game = Arc::new(game);
    let header = Header { map: "Hamburg".into(), day: 20444, session_start: 1428.0, from: 1429.0, density: 3, savegame: false };
    let run = |seed| simulate(map.clone(), game.clone(), &header, 1449.0, seed, 0.5, off_map.clone());
    let ((a, depots), (b, _)) = std::thread::scope(|s| {
        let other = s.spawn(|| run(1));
        (run(1), other.join().unwrap())
    });
    assert!(a.records.iter().any(|r| r.trip.starts_with("25-12-22_")) && a.records.last().unwrap().t > 1440.0, "runs on after midnight");
    let report = compare(&a, &[b], &depots, Some(&map));
    assert_eq!(found(&report), []);
    let few: Vec<_> = report.sections.iter().filter(|s| s.compared < 5).map(|s| s.title).collect();
    assert!(few.len() <= 2, "nearly everything was compared: {few:?}");
}
