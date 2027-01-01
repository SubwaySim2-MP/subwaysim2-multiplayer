//! Night service before weekdays (config `night_service`, off unless the host asks for it):
//! the game runs trains through the night only at weekends. With it, the nights before
//! Monday to Friday get trips of the coming Saturday. Such a night is in two day plans: the
//! day before runs Saturday's trips from after midnight (24:45, 25:03, ...) on from its own
//! last trains, and the weekday itself those from early in the morning up to its first ones.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::Deserialize;

use super::{GameData, Timetable};
use crate::dates;

/// min: a weekday's trips before this belong to the night, later ones to the morning
const NIGHT_SPLIT: f64 = 150.0;
/// min: a night trip starts before this
const NIGHT_LIMIT: f64 = 360.0;
/// min: a day's own trains may be over from this on
const EVENING: f64 = 1380.0;
/// min a night trip keeps to the weekday's own trips of the same way
const NIGHT_MARGIN: f64 = 5.0;
/// empty runs in a row between two trips of a night train (into the siding and out again)
const EMPTY_RUNS: usize = 4;
/// min an empty train waits between two runs until it is in the way of the night's trains
const LONG_WAIT: f64 = 30.0;

/// `night_service = true` for every line that runs on Saturday nights, or a list of lines.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum NightService {
    All(bool),
    Lines(Vec<String>),
}

impl Default for NightService {
    fn default() -> Self {
        NightService::All(false)
    }
}

impl NightService {
    pub fn is_on(&self) -> bool {
        match self {
            NightService::All(on) => *on,
            NightService::Lines(lines) => !lines.is_empty(),
        }
    }

    fn includes(&self, line: &str) -> bool {
        match self {
            NightService::All(on) => *on,
            NightService::Lines(lines) => lines.iter().any(|l| l.eq_ignore_ascii_case(line)),
        }
    }
}

/// A trip with passengers of a line.
fn is_service(t: &Timetable) -> bool {
    !t.is_service_run && !t.is_parking && !t.line.is_empty() && !t.stops.is_empty()
}

/// A train without passengers that stands somewhere for long in the night. No trains pass it
/// there with night service, and on the line it would hold them up (Hamburg has one waiting
/// on the U3 ring from 0:50 to 2:35).
pub fn in_the_way(chain: &[Arc<Timetable>]) -> bool {
    chain.iter().all(|t| t.is_service_run && !t.real.is_empty())
        && chain.windows(2).any(|w| {
            let arrives = w[0].real_arrival(w[0].real.len() - 1);
            arrives.rem_euclid(1440.0) < NIGHT_SPLIT && w[1].first_arrival() - arrives >= LONG_WAIT
        })
}

/// An empty train's last run, which only waits in a siding for the morning (on Gesamt from
/// 0:55 to 4:07). Night trains turn in those sidings.
pub fn waits_for_the_morning(t: &Timetable) -> bool {
    t.is_service_run && t.followup_id.is_none() && t.stops.len() == 1 && !t.real.is_empty() && t.real_time(0) - t.real_arrival(0) >= LONG_WAIT
}

/// (line, first station, last station)
type Way<'a> = (&'a str, &'a str, &'a str);

fn way(t: &Timetable) -> Way<'_> {
    let station = |i: usize| t.stops.get(i).map_or("", |s| s.station.as_str());
    (&t.line, station(0), station(t.last_index()))
}

/// The last start of a night and the first one of the morning, of a day plan's trips.
#[derive(Default, Clone, Copy)]
struct Gap {
    night_ends: f64,
    morning: Option<f64>,
}

impl Gap {
    fn add(&mut self, start: f64) {
        if start >= 1440.0 {
            self.night_ends = self.night_ends.max(start - 1440.0);
        } else if start < NIGHT_SPLIT {
            self.night_ends = self.night_ends.max(start);
        } else if self.morning.is_none_or(|m| start < m) {
            self.morning = Some(start);
        }
    }

    fn holds(&self, start: f64) -> bool {
        self.morning.is_some_and(|m| start > self.night_ends + NIGHT_MARGIN && start < (m - NIGHT_MARGIN).min(NIGHT_LIMIT))
    }
}

impl GameData {
    /// The trips a day runs at night besides its own plan (`night_service`): before a Monday
    /// to Friday, that night's part after midnight (times from 1440 on, Sunday to Thursday),
    /// and on a Monday to Friday its part up to the first own trains. In the order of
    /// Saturday's plan, linked among each other and over midnight.
    pub fn night_trips(&self, unix_day: i64) -> Vec<Arc<Timetable>> {
        let wday = dates::lua_wday(unix_day); // Sunday = 1
        if !self.night_service.is_on() || wday == 7 {
            return Vec::new();
        }
        let (morning, evening) = (wday >= 2, wday <= 5);
        let own = self.trips_for(unix_day);
        let saturday = self.trips_for(unix_day + 7 - wday);
        let mut ways: HashMap<Way, Gap> = HashMap::new();
        let mut lines: HashMap<&str, Gap> = HashMap::new();
        // the last own departure, per line and per first station of a line
        let mut last_of_line: HashMap<&str, f64> = HashMap::new();
        let mut last_from: HashMap<(&str, &str), f64> = HashMap::new();
        for t in own.iter().filter(|t| is_service(t)) {
            let start = t.first_arrival();
            ways.entry(way(t)).or_default().add(start);
            lines.entry(t.line.as_str()).or_default().add(start);
            let (line, from, _) = way(t);
            for last in [last_of_line.entry(line).or_insert(start), last_from.entry((line, from)).or_insert(start)] {
                *last = last.max(start);
            }
        }
        let own_keys: HashSet<String> = own.iter().map(|t| t.game_key()).collect();
        let own_ids: HashSet<i64> = own.iter().map(|t| t.id).collect();
        let new = |t: &Timetable| !own_ids.contains(&t.id) && !own_keys.contains(&t.game_key());

        let in_the_morning = |t: &Timetable| {
            // a way the weekday doesn't have goes by its line
            let gap = ways.get(&way(t)).filter(|g| g.morning.is_some()).or_else(|| lines.get(t.line.as_str()));
            gap.is_some_and(|g| g.holds(t.first_arrival()))
        };
        let after_the_last = |t: &Timetable| {
            let (line, from, _) = way(t);
            let last = last_from.get(&(line, from)).filter(|&&m| m >= EVENING).or_else(|| last_of_line.get(line));
            let start = t.first_arrival();
            (EVENING..1440.0 + NIGHT_LIMIT).contains(&start) && last.is_some_and(|&m| start > m + NIGHT_MARGIN)
        };
        let trips: HashSet<i64> = saturday
            .iter()
            .filter(|t| is_service(t) && new(t) && self.night_service.includes(&t.line))
            .filter(|t| (morning && in_the_morning(t)) || (evening && after_the_last(t)))
            .map(|t| t.id)
            .collect();
        // and the empty runs that take a train from one of them to the next
        let by_id: HashMap<i64, &Arc<Timetable>> = saturday.iter().map(|t| (t.id, t)).collect();
        let mut chosen = trips.clone();
        for id in &trips {
            let mut current = by_id[id];
            let mut between = Vec::new();
            while let Some(next) = current.followup_id.filter(|_| current.continues).and_then(|f| by_id.get(&f)) {
                if trips.contains(&next.id) {
                    chosen.extend(between);
                    break;
                }
                if !next.is_service_run || next.is_parking || !new(next) || between.len() >= EMPTY_RUNS {
                    break;
                }
                between.push(next.id);
                current = next;
            }
        }
        saturday
            .iter()
            .filter(|t| chosen.contains(&t.id))
            .map(|t| {
                // a train runs on over midnight: those links stay (`next_day_trip`)
                let mut trip = Timetable::clone(t);
                let other = |i: i64| self.timetables.get(&i);
                trip.source_id = trip.source_id.filter(|&i| chosen.contains(&i) || other(i).is_some_and(|o| o.days_until(t) == 1));
                trip.followup_id = trip.followup_id.filter(|&i| chosen.contains(&i) || other(i).is_some_and(|o| t.days_until(o) == 1));
                Arc::new(trip)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A trip of line `line` from `from` to `to`, starting at minute `start`.
    fn trip(line: &str, from: &str, to: &str, start: i64, followup: Option<i64>, service_run: bool) -> Value {
        let stop = |station: &str, departure: i64| json!({ "station": { "$station": station }, "platform": "1", "departure": departure });
        let mut t = json!({ "line": line, "departureTime": start, "isServiceRun": service_run, "stops": [stop(from, 0), stop(to, 5)] });
        if let Some(f) = followup {
            t["followupTimetable"] = json!({ "$timetable": f });
        }
        t
    }

    fn data() -> GameData {
        let game = json!({
            "format": "SWS2_Multiplayer.gamedata", "version": 1, "mapName": "Testmap",
            "stations": {},
            "timetables": {
                // the weekday: the last trains of the night at 0:30 and (of this day) 24:40, the first at 4:00
                "1": trip("U1", "A", "B", 30, None, false),
                "2": trip("U1", "A", "B", 240, None, false),
                "3": trip("U1", "A", "B", 1480, None, false),
                "4": trip("U2", "A", "B", 270, None, false),
                // Saturday, one train: a trip before the gap, two in it with an empty run between, one after it
                "11": trip("U1", "A", "B", 42, Some(12), false),
                "12": trip("U1", "A", "B", 60, Some(13), false),
                "13": trip("", "B", "A", 70, Some(14), true),
                "14": trip("U1", "A", "B", 180, Some(15), false),
                "15": trip("U1", "A", "B", 237, None, false),
                "16": trip("U2", "A", "B", 120, None, false),
                "17": trip("U3", "A", "B", 120, None, false),
            },
            "dayPlans": { "2": [1, 2, 3, 4], "7": [11, 12, 13, 14, 15, 16, 17] },
        });
        GameData::from_value(&game, "test".into()).unwrap()
    }

    fn ids(trips: &[Arc<Timetable>]) -> Vec<i64> {
        trips.iter().map(|t| t.id).collect()
    }

    #[test]
    fn fills_the_gap() {
        let monday = dates::parse_iso("2026-12-14").unwrap();
        let mut g = data();
        assert!(g.night_trips(monday).is_empty(), "off unless the config asks for it");

        g.night_service = NightService::All(true);
        let night = g.night_trips(monday);
        // 11 is 2 min after the weekday's last trip, 15 3 min before its first; U3 doesn't run on weekdays
        assert_eq!(ids(&night), [12, 13, 14, 16]);
        assert_eq!((night[0].followup_id, night[2].followup_id), (Some(13), None), "linked only among each other");
        assert_eq!(g.timetables[&14].followup_id, Some(15), "Saturday's own trips are untouched");

        g.night_service = NightService::Lines(vec!["u2".into()]);
        assert_eq!(ids(&g.night_trips(monday)), [16]);
        for (date, what) in [("2026-12-19", "Saturday"), ("2026-12-20", "Sunday")] {
            let night = g.night_trips(dates::parse_iso(date).unwrap());
            assert!(night.iter().all(|t| t.first_arrival() >= EVENING), "{what} has its own morning");
        }
    }

    /// The night after a weekday starts on that day's own plan: Saturday's late trips go on
    /// from its last trains.
    #[test]
    fn after_the_last_trains() {
        let game = json!({
            "format": "SWS2_Multiplayer.gamedata", "version": 1, "mapName": "Testmap",
            "stations": {},
            "timetables": {
                "1": trip("U1", "A", "B", 240, None, false),
                "3": trip("U1", "A", "B", 1470, None, false),
                // Saturday: as the weekday until 24:30, then on
                "11": trip("U1", "A", "B", 1470, None, false),
                "12": trip("U1", "A", "B", 1480, None, false),
                "13": trip("U1", "A", "B", 1575, None, false),
            },
            "dayPlans": { "1": [1, 3], "5": [1, 3], "6": [1, 3], "7": [11, 12, 13] },
        });
        let mut g = GameData::from_value(&game, "test".into()).unwrap();
        g.night_service = NightService::All(true);
        // Thursday 31 December 2026 and Sunday 3 January 2027: the next day is a weekday
        for date in ["2026-12-31", "2027-01-03"] {
            assert_eq!(ids(&g.night_trips(dates::parse_iso(date).unwrap())), [12, 13], "{date}");
        }
        // Friday's own plan goes on into Saturday in the game
        assert!(g.night_trips(dates::parse_iso("2027-01-01").unwrap()).is_empty());
    }

    #[test]
    fn waiting_empty_trains() {
        let chain = |trips: &[(i64, bool)]| {
            let mut g = data();
            for (id, &(start, service_run)) in (100..).zip(trips) {
                let t = trip("", "A", "B", start, None, service_run);
                g.timetables.insert(id, Arc::new(Timetable::parse(id, &t, None)));
            }
            let mut chain: Vec<Arc<Timetable>> = (100..100 + trips.len() as i64).map(|i| g.timetables[&i].clone()).collect();
            for t in &mut chain {
                Arc::make_mut(t).real = vec![0, 1];
            }
            chain
        };
        assert!(in_the_way(&chain(&[(35, true), (155, true)])), "waits from 0:40 to 2:35");
        assert!(!in_the_way(&chain(&[(35, true), (50, true)])), "goes on soon");
        assert!(!in_the_way(&chain(&[(35, true), (155, false)])), "takes passengers later");
        assert!(!in_the_way(&chain(&[(600, true), (720, true)])), "by day");
    }

    #[test]
    fn config() {
        #[derive(Deserialize)]
        struct C {
            #[serde(default)]
            night_service: NightService,
        }
        let read = |text: &str| toml::from_str::<C>(text).unwrap().night_service;
        assert!(!read("").is_on() && !read("night_service = false").is_on() && !read("night_service = []").is_on());
        assert!(read("night_service = true").includes("U8"));
        let lines = read("night_service = [\"U1\"]");
        assert!(lines.is_on() && lines.includes("u1") && !lines.includes("U2"));
        assert!(toml::from_str::<C>("night_service = \"U1\"").is_err());
    }
}
