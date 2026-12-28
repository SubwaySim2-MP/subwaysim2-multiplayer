//! Compares a recording with others: a singleplayer game with the server's traffic of the same
//! hours, or with other games.
//!
//! The game leaves things to chance (train types, signal delays), and so does the server. The
//! others are therefore several runs, and only what lies outside all of them is a difference.
//!
//! One late train makes others late. So nothing here compares times of day: it compares how long
//! a train takes from stop to stop, how long it stands, how long before it a signal clears. A
//! difference shows up where it arises, not in everything behind it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use crate::mapdata::MapData;
use crate::recording::{Event, Place, Recording, LIMIT_NAMES, NONE, TRACK, VEHICLE};

/// min: a trip this close to either end of the recording may be missing by chance
const MARGIN: f64 = 3.0;
/// s (standing, driving, signals clearing)
const TIME_TOLERANCE: f64 = 10.0;
/// s a train may appear earlier or later: the game goes through its timetables in turns
const APPEARS_TOLERANCE: f64 = 30.0;
/// m
const PLACE_TOLERANCE: f64 = 2.0;
/// km/h, in the middle of all trains there
const SPEED_TOLERANCE: f64 = 5.0;
/// m around a change of limits that is not compared
const LIMIT_MARGIN: f64 = 15.0;
/// m of track whose speeds are taken together
const SPEED_STRETCH: f64 = 50.0;

#[derive(Debug, Default, Clone)]
struct Stand {
    platform: String,
    at: Place,
    /// None: it stood there before the recording started
    arrived: Option<f64>,
    departed: Option<f64>,
}

#[derive(Debug, Clone)]
struct Passed {
    t: f64,
    signal: String,
    aspect: String,
    speed: f64,
}

#[derive(Debug, Clone)]
struct Spot {
    t: f64,
    at: Place,
    /// km/h; None where only a limit changed
    speed: Option<f64>,
    limits: [f64; 5],
    bodiless: bool,
}

#[derive(Debug, Default, Clone)]
struct Trip {
    first: f64,
    last: f64,
    /// it appeared with this trip: time, stop, platform
    appeared: Option<(f64, usize, String)>,
    /// the trip its train ran before
    before: Option<String>,
    stands: BTreeMap<usize, Stand>,
    passed: Vec<Passed>,
    /// signal -> times it showed a route for the train
    cleared: HashMap<String, Vec<f64>>,
    spots: Vec<Spot>,
    /// m, rounded: the train the game or the server drew for it
    length: i64,
    player: bool,
}

/// A way between two stops that follow each other in a trip.
struct Way<'a> {
    from: usize,
    to: usize,
    a: &'a Stand,
    b: &'a Stand,
    departed: f64,
    arrived: f64,
}

impl Trip {
    fn ways(&self) -> Vec<Way<'_>> {
        let stands: Vec<_> = self.stands.iter().collect();
        let pairs = stands.windows(2).filter_map(|w| {
            let ((&from, a), (&to, b)) = (w[0], w[1]);
            Some(Way { from, to, a, b, departed: a.departed?, arrived: b.arrived? })
        });
        pairs.filter(|w| w.arrived > w.departed).collect()
    }

    /// The same way in another run, over the same platforms.
    fn way_like(&self, way: &Way) -> Option<Way<'_>> {
        self.ways().into_iter().find(|w| (w.from, w.to) == (way.from, way.to) && w.a.platform == way.a.platform && w.b.platform == way.b.platform)
    }

    fn passed_on<'a>(&'a self, way: &Way) -> impl Iterator<Item = &'a Passed> {
        let (from, to) = (way.departed, way.arrived);
        self.passed.iter().filter(move |p| p.t >= from && p.t <= to)
    }

    fn bodiless_on(&self, way: &Way) -> bool {
        self.spots.iter().any(|s| s.bodiless && s.t >= way.departed && s.t <= way.arrived)
    }

    /// The limits at a place it drove over, None near a change or where it wasn't recorded.
    fn limit_at(&self, at: Place, kind: usize) -> Option<f64> {
        let pair = self.spots.windows(2).find(|w| w[0].at.0 == at.0 && w[1].at.0 == at.0 && w[0].at.1 <= at.1 && at.1 <= w[1].at.1)?;
        let limit = pair[0].limits[kind];
        let near = self.spots.iter().any(|s| s.at.0 == at.0 && (s.at.1 - at.1).abs() < LIMIT_MARGIN && s.limits[kind] != limit);
        (!near && pair[1].limits[kind] == limit).then_some(limit)
    }

    fn speed_at(&self, at: Place) -> Option<f64> {
        let drives: Vec<&Spot> = self.spots.iter().filter(|s| s.speed.is_some() && s.at.0 == at.0).collect();
        let pair = drives.windows(2).find(|w| w[0].at.1 <= at.1 && at.1 <= w[1].at.1 && w[1].at.1 > w[0].at.1)?;
        let share = (at.1 - pair[0].at.1) / (pair[1].at.1 - pair[0].at.1);
        let (a, b) = (pair[0].speed?, pair[1].speed?);
        // at constant acceleration v2 grows with the way
        Some((a * a + (b * b - a * a) * share).max(0.0).sqrt())
    }
}

/// A recording by trips.
struct Run {
    trips: BTreeMap<String, Trip>,
    /// trips that found no room, with the reasons
    refused: BTreeMap<String, BTreeSet<String>>,
    from: f64,
    to: f64,
}

impl Run {
    fn new(recording: &Recording) -> Run {
        let from = recording.header.from;
        let mut trips: BTreeMap<String, Trip> = BTreeMap::new();
        let mut refused: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut now: HashMap<u32, (String, [f64; 5], bool, i64)> = HashMap::new();
        for r in &recording.records {
            if let Event::Fail { reason, platform, .. } = &r.event {
                refused.entry(r.trip.clone()).or_default().insert(format!("{platform}: {reason}"));
                continue;
            }
            if r.trip.is_empty() {
                continue;
            }
            let (current, limits, bodiless, length) = now.entry(r.train).or_insert_with(|| (String::new(), [NONE; 5], false, 0));
            if let Event::On { length: metres, .. } = &r.event {
                *length = metres.round() as i64;
            }
            let started = !trips.contains_key(&r.trip);
            let trip = trips.entry(r.trip.clone()).or_default();
            if started {
                trip.first = r.t;
            }
            trip.last = r.t;
            trip.length = *length;
            if *current != r.trip && !matches!(r.event, Event::Depart { .. }) {
                if started && !current.is_empty() {
                    trip.before = Some(current.clone());
                }
                current.clone_from(&r.trip);
            }
            // what was there when the recording started came at an unknown time
            let known = r.t - from > 0.05;
            match &r.event {
                Event::On { stop, platform, .. } if known => trip.appeared = Some((r.t, *stop, platform.clone())),
                Event::Arrive { stop, platform, at } => {
                    trip.stands.insert(*stop, Stand { platform: platform.clone(), at: *at, arrived: known.then_some(r.t), departed: None });
                }
                Event::Depart { stop } => {
                    if let Some(stand) = trip.stands.get_mut(stop) {
                        stand.departed.get_or_insert(r.t);
                    }
                }
                Event::Route { signal, .. } => trip.cleared.entry(signal.clone()).or_default().push(r.t),
                Event::Pass { signal, aspect, speed } => {
                    trip.passed.push(Passed { t: r.t, signal: signal.clone(), aspect: aspect.clone(), speed: *speed });
                }
                Event::Limits { at, limits: new, bodiless: far } => {
                    (*limits, *bodiless) = (*new, *far);
                    trip.spots.push(Spot { t: r.t, at: *at, speed: None, limits: *new, bodiless: *far });
                }
                Event::At { at, speed, bodiless: far } => {
                    *bodiless = *far;
                    trip.spots.push(Spot { t: r.t, at: *at, speed: Some(*speed), limits: *limits, bodiless: *far });
                }
                Event::Player => trip.player = true,
                _ => {}
            }
        }
        Run { trips, refused, from, to: recording.to }
    }

    /// Would the trip be in every recording of these minutes?
    fn is_inside(&self, trip: &Trip) -> bool {
        trip.first <= self.to - MARGIN && trip.last >= self.from + MARGIN
    }
}

/// What trains of one length do wherever it doesn't depend on the trip.
#[derive(Default)]
struct ByLength {
    /// platform, segment, length -> metres
    places: HashMap<(String, i64, i64), Vec<f64>>,
    /// length -> km/h
    vmax: HashMap<i64, Vec<f64>>,
    /// line -> lengths
    lines: HashMap<String, Vec<i64>>,
}

impl ByLength {
    fn new(runs: &[Run]) -> ByLength {
        let mut out = ByLength::default();
        for (id, trip) in runs.iter().flat_map(|r| &r.trips).filter(|(_, t)| !t.player) {
            out.lines.entry(line_of(id)).or_default().push(trip.length);
            for stand in trip.stands.values() {
                out.places.entry((stand.platform.clone(), stand.at.0, trip.length)).or_default().push(stand.at.1);
            }
            if let Some(spot) = trip.spots.last() {
                out.vmax.entry(trip.length).or_default().push(spot.limits[VEHICLE]);
            }
        }
        out
    }
}

/// "WA -> K" of "26-12-22_WA:0387_K:0427", "WA -> K (service run)" with "_SR" behind it.
fn line_of(id: &str) -> String {
    let ends: Vec<&str> = id.split('_').filter_map(|part| Some(part.split_once(':')?.0)).collect();
    ends.join(" -> ") + if id.ends_with("_SR") { " (service run)" } else { "" }
}

/// Equal differences: the same thing at the same place.
#[derive(Debug, Default, Clone)]
pub struct Group {
    pub what: String,
    /// each with its trip and time
    pub cases: Vec<String>,
    /// how far off the worst is
    pub worst: f64,
}

#[derive(Debug, Default, Clone)]
pub struct Section {
    pub title: &'static str,
    pub compared: usize,
    pub groups: BTreeMap<String, Group>,
}

impl Section {
    fn new(title: &'static str) -> Section {
        Section { title, ..Default::default() }
    }

    fn add(&mut self, what: String, size: f64, case: String) {
        let group = self.groups.entry(what.clone()).or_insert_with(|| Group { what, ..Default::default() });
        if size.abs() > group.worst.abs() || group.cases.is_empty() {
            group.worst = size;
        }
        group.cases.push(case);
    }

    pub fn differences(&self) -> usize {
        self.groups.values().map(|g| g.cases.len()).sum()
    }

    /// % of what was compared
    pub fn share(&self) -> f64 {
        100.0 * self.differences() as f64 / self.compared.max(1) as f64
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub sections: Vec<Section>,
    pub notes: Vec<String>,
}

/// How far a value lies outside all the others'; 0 within.
fn outside(value: f64, others: &[f64]) -> f64 {
    let lo = others.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = others.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if value < lo {
        value - lo
    } else if value > hi {
        value - hi
    } else {
        0.0
    }
}

fn clock(t: f64) -> String {
    let s = (t.rem_euclid(1440.0) * 60.0) as i64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn kmh(v: f64) -> String {
    if v >= NONE { "none".into() } else { format!("{v:.0}") }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn list<T: std::fmt::Display>(values: impl IntoIterator<Item = T>) -> String {
    let texts: BTreeSet<String> = values.into_iter().map(|v| v.to_string()).collect();
    texts.into_iter().collect::<Vec<_>>().join(" or ")
}

/// A trip of the first recording that others have too.
struct Shared<'a> {
    id: &'a String,
    trip: &'a Trip,
    same: Vec<&'a Trip>,
}

/// A stop of such a trip, with the others' stands there.
struct SharedStand<'a> {
    id: &'a String,
    trip: &'a Trip,
    stop: usize,
    stand: &'a Stand,
    others: Vec<&'a Stand>,
}

impl SharedStand<'_> {
    fn on_the_same_platform(&self) -> impl Iterator<Item = &Stand> {
        self.others.iter().copied().filter(|o| o.platform == self.stand.platform)
    }
}

/// A way from stop to stop that others drove over the same platforms.
struct SharedWay<'a> {
    id: &'a String,
    trip: &'a Trip,
    way: Way<'a>,
    /// "platform -> platform"
    name: String,
    others: Vec<(&'a Trip, Way<'a>)>,
}

/// A signal passed on such a way, with those of the others that passed it there too.
struct SharedPass<'a> {
    id: &'a String,
    trip: &'a Trip,
    passed: &'a Passed,
    there: Vec<(&'a Trip, &'a Passed)>,
}

/// One recording against others: a method per section of the report.
struct Comparison<'a> {
    game: Run,
    runs: Vec<Run>,
    by_length: ByLength,
    depot_stops: &'a HashSet<(String, usize)>,
    map: Option<&'a MapData>,
}

/// `one` against `others`. `depot_stops`: stops at parking tracks every game gives out anew.
pub fn compare(one: &Recording, others: &[Recording], depot_stops: &HashSet<(String, usize)>, map: Option<&MapData>) -> Report {
    let runs: Vec<Run> = others.iter().map(Run::new).collect();
    let c = Comparison { game: Run::new(one), by_length: ByLength::new(&runs), runs, depot_stops, map };
    let shared = c.shared();
    let stands = c.stands(&shared);
    let ways = c.ways(&shared);
    let passes = c.passes(&ways);

    let (trips, knock_on) = c.trips();
    let [driving, driving_far] = c.driving(&ways);
    let [aspects, speeds_shown] = c.aspects(&passes);
    let sections = vec![
        trips,
        c.chains(&shared),
        c.lengths(&shared),
        c.appears(&shared),
        c.platforms(&stands),
        c.places(&stands),
        c.standing(&stands),
        driving,
        driving_far,
        c.way_signals(&ways),
        aspects,
        speeds_shown,
        c.clearing(&passes),
        c.limits(&shared),
        c.speeds(&shared),
    ];

    let mut notes = Vec::new();
    if knock_on > 0 {
        notes.push(format!("{knock_on} more trips differ because their trains' trips before do"));
    }
    let players = c.game.trips.values().filter(|t| t.player).count();
    if players > 0 {
        notes.push(format!("{players} trips left out: a player drove them"));
    }
    Report { sections, notes }
}

impl Comparison<'_> {
    fn signal_name(&self, id: &str) -> String {
        let signal = self.map.and_then(|m| m.signals.iter().find(|s| s.id == id));
        signal.and_then(|s| s.name.clone()).filter(|n| !n.is_empty() && n != "Signal").unwrap_or_else(|| id.to_string())
    }

    fn is_depot(&self, id: &str, stop: usize) -> bool {
        self.depot_stops.contains(&(id.to_string(), stop))
    }

    // -- what is compared --------------------------------------------------------------------

    /// The trip in the other recordings.
    fn in_runs(&self, id: &str) -> Vec<&Trip> {
        self.runs.iter().filter_map(|r| r.trips.get(id)).filter(|t| !t.player).collect()
    }

    fn shared(&self) -> Vec<Shared<'_>> {
        let trips = self.game.trips.iter().filter(|(_, t)| !t.player);
        trips.map(|(id, trip)| Shared { id, trip, same: self.in_runs(id) }).filter(|s| !s.same.is_empty()).collect()
    }

    fn stands<'a>(&self, shared: &[Shared<'a>]) -> Vec<SharedStand<'a>> {
        let mut out = Vec::new();
        for &Shared { id, trip, ref same } in shared {
            for (&stop, stand) in &trip.stands {
                let others: Vec<&Stand> = same.iter().filter_map(|t| t.stands.get(&stop)).collect();
                if !others.is_empty() {
                    out.push(SharedStand { id, trip, stop, stand, others });
                }
            }
        }
        out
    }

    fn ways<'a>(&self, shared: &[Shared<'a>]) -> Vec<SharedWay<'a>> {
        let mut out = Vec::new();
        for &Shared { id, trip, ref same } in shared {
            for way in trip.ways() {
                let others: Vec<(&Trip, Way)> = same.iter().filter_map(|t| Some((*t, t.way_like(&way)?))).collect();
                if !others.is_empty() {
                    let name = format!("{} -> {}", way.a.platform, way.b.platform);
                    out.push(SharedWay { id, trip, way, name, others });
                }
            }
        }
        out
    }

    fn passes<'a>(&self, ways: &[SharedWay<'a>]) -> Vec<SharedPass<'a>> {
        let mut out = Vec::new();
        for &SharedWay { id, trip, ref way, ref others, .. } in ways {
            for passed in trip.passed_on(way) {
                let there = others.iter().filter_map(|(t, w)| Some((*t, t.passed_on(w).find(|p| p.signal == passed.signal)?))).collect();
                out.push(SharedPass { id, trip, passed, there });
            }
        }
        out
    }

    // -- the sections ------------------------------------------------------------------------

    /// Also how many more trips differ only because their trains' trips before do.
    fn trips(&self) -> (Section, usize) {
        let (game, runs) = (&self.game, &self.runs);
        let mut trips = Section::new("Trips that run");
        let mut knock_on = 0;
        for (id, trip) in game.trips.iter().filter(|(_, t)| !t.player && game.is_inside(t)) {
            trips.compared += 1;
            if self.in_runs(id).is_empty() {
                if trip.before.as_ref().is_some_and(|b| self.in_runs(b).is_empty()) {
                    knock_on += 1;
                    continue;
                }
                let reasons: BTreeSet<&String> = runs.iter().filter_map(|r| r.refused.get(id)).flatten().collect();
                let place = trip.stands.values().next().map_or("?", |s| s.platform.as_str());
                trips.add(format!("only in the first recording, from {place}"), 1.0, format!("{id}, {} {}", clock(trip.first), list(reasons)));
            }
        }
        let everywhere: Vec<&String> = runs.first().map(|r| r.trips.keys().filter(|id| runs.iter().all(|r| r.trips.get(*id).is_some_and(|t| r.is_inside(t)))).collect()).unwrap_or_default();
        for id in everywhere.into_iter().filter(|id| !game.trips.contains_key(*id)) {
            trips.compared += 1;
            let trip = &runs[0].trips[id];
            if trip.before.as_ref().is_some_and(|b| !game.trips.contains_key(b)) {
                knock_on += 1;
                continue;
            }
            let place = trip.stands.values().next().map_or("?", |s| s.platform.as_str());
            let reasons = game.refused.get(id).map(|r| format!(", no room: {}", list(r))).unwrap_or_default();
            trips.add(format!("missing in the first recording, from {place}"), 1.0, format!("{id}, {}{reasons}", clock(trip.first)));
        }
        (trips, knock_on)
    }

    fn chains(&self, shared: &[Shared]) -> Section {
        let mut chains = Section::new("Which trip a train runs next");
        for Shared { id, trip, same } in shared {
            let before: Vec<&String> = same.iter().filter_map(|t| t.before.as_ref()).collect();
            if let Some(own) = trip.before.as_ref().filter(|_| !before.is_empty()) {
                chains.compared += 1;
                if !before.contains(&own) {
                    chains.add("another trip before".into(), 1.0, format!("{id} after {own}, the others after {}", list(before)));
                }
            }
        }
        chains
    }

    fn lengths(&self, shared: &[Shared]) -> Section {
        let mut lengths = Section::new("Lengths of the trains (m)");
        for Shared { id, trip, .. } in shared {
            if let Some(theirs) = self.by_length.lines.get(&line_of(id)).filter(|_| trip.length > 0) {
                lengths.compared += 1;
                if !theirs.contains(&trip.length) {
                    lengths.add(format!("{}: {} instead of {}", line_of(id), trip.length, list(theirs)), 1.0, format!("{id}, {}", clock(trip.first)));
                }
            }
        }
        lengths
    }

    fn appears(&self, shared: &[Shared]) -> Section {
        let mut appears = Section::new("Where and when trains appear");
        for Shared { id, trip, same } in shared {
            let Some((t, stop, platform)) = &trip.appeared else { continue };
            let others: Vec<&(f64, usize, String)> = same.iter().filter_map(|t| t.appeared.as_ref()).collect();
            if others.is_empty() {
                continue;
            }
            appears.compared += 1;
            if !self.is_depot(id, *stop) && !others.iter().any(|o| (o.1, &o.2) == (*stop, platform)) {
                appears.add(format!("at {platform}, the others at {}", list(others.iter().map(|o| &o.2))), 1.0, format!("{id}, {}", clock(*t)));
            } else {
                let off = outside(*t, &others.iter().map(|o| o.0).collect::<Vec<_>>()) * 60.0;
                if off.abs() > APPEARS_TOLERANCE {
                    appears.add(format!("at {platform} {}", if off > 0.0 { "later" } else { "earlier" }), off, format!("{id}, {}: {off:+.0} s", clock(*t)));
                }
            }
        }
        appears
    }

    fn platforms(&self, stands: &[SharedStand]) -> Section {
        let mut platforms = Section::new("Platforms");
        for s @ SharedStand { id, trip, stop, stand, others } in stands {
            if self.is_depot(id, *stop) {
                continue;
            }
            platforms.compared += 1;
            if s.on_the_same_platform().next().is_none() {
                let there = list(others.iter().map(|o| &o.platform));
                platforms.add(format!("{} instead of {there}", stand.platform), 1.0, format!("{id}, stop {stop}, {}", clock(stand.arrived.unwrap_or(trip.first))));
            }
        }
        platforms
    }

    /// Where a train stops depends on its length.
    fn places(&self, stands: &[SharedStand]) -> Section {
        let mut places = Section::new("Where trains stop (m)");
        for SharedStand { id, trip, stop, stand, .. } in stands {
            if let Some(there) = self.by_length.places.get(&(stand.platform.clone(), stand.at.0, trip.length)) {
                places.compared += 1;
                let off = outside(stand.at.1, there);
                if off.abs() > PLACE_TOLERANCE {
                    places.add(stand.platform.clone(), off, format!("{id}, stop {stop}: {off:+.1} m"));
                }
            }
        }
        places
    }

    fn standing(&self, stands: &[SharedStand]) -> Section {
        let mut standing = Section::new("Time at stops (s)");
        let time = |s: &Stand| Some((s.departed? - s.arrived?) * 60.0);
        for s @ SharedStand { id, stop, stand, .. } in stands {
            let others: Vec<f64> = s.on_the_same_platform().filter_map(time).collect();
            if let Some(own) = time(stand).filter(|_| !others.is_empty()) {
                standing.compared += 1;
                let off = outside(own, &others);
                if off.abs() > TIME_TOLERANCE {
                    let how = if off > 0.0 { "longer" } else { "shorter" };
                    standing.add(format!("{} {how}", stand.platform), off, format!("{id}, stop {stop}, {}: {own:.0} s, {off:+.0}", clock(stand.arrived.unwrap())));
                }
            }
        }
        standing
    }

    /// Trains with bodies, and those without.
    fn driving(&self, ways: &[SharedWay]) -> [Section; 2] {
        let mut driving = Section::new("Time from stop to stop (s)");
        let mut driving_far = Section::new("Time from stop to stop, trains without bodies (s)");
        for SharedWay { id, trip, way, name, others } in ways {
            let own = (way.arrived - way.departed) * 60.0;
            let times: Vec<f64> = others.iter().map(|(_, w)| (w.arrived - w.departed) * 60.0).collect();
            let section = if trip.bodiless_on(way) { &mut driving_far } else { &mut driving };
            section.compared += 1;
            let off = outside(own, &times);
            if off.abs() > TIME_TOLERANCE {
                let how = if off > 0.0 { "slower" } else { "faster" };
                section.add(format!("{name} {how}"), off, format!("{id}, {}: {own:.0} s, {off:+.0}", clock(way.departed)));
            }
        }
        [driving, driving_far]
    }

    fn way_signals(&self, ways: &[SharedWay]) -> Section {
        let mut way_signals = Section::new("Signals passed");
        for SharedWay { id, trip, way, name, others } in ways {
            let theirs: Vec<HashSet<&str>> = others.iter().map(|(t, w)| t.passed_on(w).map(|p| p.signal.as_str()).collect()).collect();
            let ours: HashSet<&str> = trip.passed_on(way).map(|p| p.signal.as_str()).collect();
            way_signals.compared += ours.len();
            for signal in ours.iter().filter(|s| !theirs.iter().any(|t| t.contains(*s))) {
                way_signals.add(format!("{} only in the first recording", self.signal_name(signal)), 1.0, format!("{id}, {name}"));
            }
            for signal in theirs[0].iter().filter(|s| theirs.iter().all(|t| t.contains(*s)) && !ours.contains(*s)) {
                way_signals.add(format!("{} not in the first recording", self.signal_name(signal)), 1.0, format!("{id}, {name}"));
            }
        }
        way_signals
    }

    /// The aspects of passed signals, and their speeds.
    fn aspects(&self, passes: &[SharedPass]) -> [Section; 2] {
        let mut aspects = Section::new("Aspects of passed signals");
        let mut speeds_shown = Section::new("Speeds of passed signals (km/h)");
        for SharedPass { id, passed, there, .. } in passes {
            let known: Vec<&Passed> = there.iter().map(|x| x.1).filter(|p| !p.aspect.is_empty()).collect();
            if known.is_empty() || passed.aspect.is_empty() {
                continue;
            }
            let signal = self.signal_name(&passed.signal);
            aspects.compared += 1;
            if !known.iter().any(|p| p.aspect == passed.aspect) {
                let what = format!("{signal}: {} instead of {}", passed.aspect, list(known.iter().map(|p| &p.aspect)));
                aspects.add(what, 1.0, format!("{id}, {}", clock(passed.t)));
            }
            speeds_shown.compared += 1;
            if !known.iter().any(|p| (p.speed - passed.speed).abs() < 0.5) {
                let what = format!("{signal}: {} instead of {}", kmh(passed.speed), list(known.iter().map(|p| kmh(p.speed))));
                speeds_shown.add(what, passed.speed - known[0].speed, format!("{id}, {}", clock(passed.t)));
            }
        }
        [aspects, speeds_shown]
    }

    fn clearing(&self, passes: &[SharedPass]) -> Section {
        let mut clearing = Section::new("How long before the train a signal clears (s)");
        let lead = |t: &Trip, p: &Passed| Some((p.t - t.cleared.get(&p.signal)?.iter().copied().filter(|&c| c <= p.t).reduce(f64::max)?) * 60.0);
        for SharedPass { id, trip, passed, there } in passes {
            let leads: Vec<f64> = there.iter().filter_map(|(t, p)| lead(t, p)).collect();
            if let Some(own) = lead(trip, passed).filter(|_| !leads.is_empty()) {
                clearing.compared += 1;
                let off = outside(own, &leads);
                if off.abs() > TIME_TOLERANCE {
                    let how = if off > 0.0 { "earlier" } else { "later" };
                    let what = format!("{} {how}", self.signal_name(&passed.signal));
                    clearing.add(what, off, format!("{id}, {}: {own:.0} s before, {off:+.0}", clock(passed.t)));
                }
            }
        }
        clearing
    }

    fn limits(&self, shared: &[Shared]) -> Section {
        let mut limits = Section::new("Speed limits on the way (km/h)");
        for Shared { id, trip, same } in shared {
            if let (Some(spot), Some(theirs)) = (trip.spots.last(), self.by_length.vmax.get(&trip.length)) {
                limits.compared += 1;
                let own = spot.limits[VEHICLE];
                if !theirs.iter().any(|v| (v - own).abs() < 0.5) {
                    let what = format!("vehicle of {} m: {} instead of {}", trip.length, kmh(own), list(theirs.iter().map(|v| kmh(*v))));
                    limits.add(what, own - theirs[0], format!("{id}, {}", clock(spot.t)));
                }
            }
            for spot in trip.spots.iter().filter(|s| s.speed.is_some()) {
                for (kind, limit_name) in LIMIT_NAMES.iter().enumerate().filter(|(kind, _)| *kind != VEHICLE) {
                    // the game doesn't keep the track's limit up to date for trains without bodies
                    if kind == TRACK && spot.bodiless {
                        continue;
                    }
                    let Some(own) = trip.limit_at(spot.at, kind) else { continue };
                    let theirs: Vec<f64> = same.iter().filter_map(|t| t.limit_at(spot.at, kind)).collect();
                    if theirs.is_empty() {
                        continue;
                    }
                    limits.compared += 1;
                    if !theirs.iter().any(|v| (v - own).abs() < 0.5) {
                        let what = format!("{limit_name} on segment {}: {} instead of {}", spot.at.0, kmh(own), list(theirs.iter().map(|v| kmh(*v))));
                        limits.add(what, own - theirs[0], format!("{id}, {}, at {:.0} m", clock(spot.t), spot.at.1));
                    }
                }
            }
        }
        limits
    }

    /// One train may have been held up: only what most of them do on a stretch counts.
    fn speeds(&self, shared: &[Shared]) -> Section {
        let mut by_stretch: BTreeMap<(i64, i64), Vec<(f64, String)>> = BTreeMap::new();
        for Shared { id, trip, same } in shared {
            for spot in trip.spots.iter().filter(|s| !s.bodiless) {
                let Some(speed) = spot.speed else { continue };
                let theirs: Vec<f64> = same.iter().filter_map(|t| t.speed_at(spot.at)).collect();
                if !theirs.is_empty() {
                    let off = outside(speed, &theirs);
                    let stretch = (spot.at.0, (spot.at.1 / SPEED_STRETCH) as i64);
                    by_stretch.entry(stretch).or_default().push((off, format!("{id}, {}: {speed:.0} km/h, {off:+.0}", clock(spot.t))));
                }
            }
        }
        let mut speeds = Section::new("Speeds on the way (km/h)");
        for ((segment, n), cases) in by_stretch.into_iter().filter(|(_, c)| c.len() >= 3) {
            speeds.compared += 1;
            let off = median(&mut cases.iter().map(|c| c.0).collect::<Vec<_>>());
            if off.abs() > SPEED_TOLERANCE {
                let from = n as f64 * SPEED_STRETCH;
                let what = format!("segment {segment}, {from:.0}-{:.0} m: {}", from + SPEED_STRETCH, if off > 0.0 { "faster" } else { "slower" });
                for (_, case) in cases.into_iter().filter(|c| c.0.abs() > SPEED_TOLERANCE) {
                    speeds.add(what.clone(), off, case);
                }
            }
        }
        speeds
    }
}

impl Report {
    /// `top` groups per section, all of them and every case with `all`. `chance`: the same
    /// comparison of one of the others with the rest, to see how much differs by itself.
    pub fn text(&self, top: usize, all: bool, chance: Option<&Report>) -> String {
        let mut out = String::new();
        for s in &self.sections {
            let n = s.differences();
            let by_chance = chance.and_then(|c| c.sections.iter().find(|x| x.title == s.title)).filter(|x| x.compared > 0);
            let result = match (s.compared, n) {
                (0, _) => "nothing to compare".into(),
                (_, 0) => "all alike".into(),
                _ => format!("{n} differ ({:.1} %{})", s.share(), by_chance.map_or(String::new(), |c| format!(", by chance {:.1} %", c.share()))),
            };
            let _ = writeln!(out, "{}: {} compared, {result}", s.title, s.compared);
            let mut groups: Vec<&Group> = s.groups.values().collect();
            groups.sort_by(|a, b| b.cases.len().cmp(&a.cases.len()).then(b.worst.abs().total_cmp(&a.worst.abs())).then(a.what.cmp(&b.what)));
            for g in groups.iter().take(if all { usize::MAX } else { top }) {
                let _ = writeln!(out, "  {:4}x {}  [{}]", g.cases.len(), g.what, g.cases[0]);
                if all {
                    for case in &g.cases[1..] {
                        let _ = writeln!(out, "         {case}");
                    }
                }
            }
            if !all && groups.len() > top {
                let _ = writeln!(out, "        and {} more places (-v shows all)", groups.len() - top);
            }
        }
        for note in &self.notes {
            let _ = writeln!(out, "{note}");
        }
        out
    }
}
