//! A load test: many players at once, without the game. They drive trains, ride along and walk
//! about on the platforms, and send what the mod sends, as often (Lua/MP_Takeover.lua,
//! MP_Avatars.lua, MP_Vehicle.lua, MP_Doors.lua). Each has a WebSocket connection of its own, as
//! from mp-relay.
//!
//!   mp-load --server ws://127.0.0.1:47820 --map Berlin [--data-dir data] [--players 32] [--seconds 60]
//!
//! tests/loadtest.py starts a server for it and reads what that server measured. Only for
//! servers of your own: 32 of these are a load.
//!
//! Prints one line of JSON: what the players got, and how exactly the trains were shown:
//! - shown: a train another player drives, near (its player sees it) or far, against where its
//!   driver had it at that moment (m)
//! - step: an AI train's new position against where the last one led one to expect it (m), for
//!   trains near enough to be seen and the others
//! - horn: from the driver's press to the others (ms)

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use mp_proto::{decode, encode, msg, seq_diff, unframe, Data, Val, PROTOCOL_VERSION};
use mp_server::gamedata::GameData;
use mp_server::mapdata::{MapData, SegId};
use mp_server::world::routing::Router;
use mp_server::{mapcheck, maps};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

/// m: the furthest the game shows trains (its largest "View Distance (AI Trains)", and until they
/// go again)
const SEEN: f64 = 750.0;
/// m: another player's train has bodies here (INTEREST 1), its cabs are seen (2)
const BODIES: f64 = 450.0;
const CABS: f64 = 40.0;
/// bytes that wait for a game that stands still while it loads, the rest is lost (Windows' UDP default)
const SOCKET: usize = 65536;
const STEP: f64 = 0.05;
const V_MAX: f64 = 14.0;
const STUCK: f64 = 90.0;

#[derive(Parser, Clone)]
struct Args {
    /// the server's WebSocket address
    #[arg(long)]
    server: String,
    #[arg(long)]
    map: String,
    #[arg(long, default_value = "data")]
    data_dir: PathBuf,
    #[arg(long, default_value_t = 32)]
    players: usize,
    /// share of the players who drive, and who ride along; the others walk
    #[arg(long, default_value_t = 0.5)]
    drive: f64,
    #[arg(long, default_value_t = 0.25)]
    ride: f64,
    /// share of the walkers (and riders) who are all at one place
    #[arg(long, default_value_t = 0.5)]
    together: f64,
    /// s a player's game stands still while it loads the map
    #[arg(long, default_value_t = 10.0)]
    loading: f64,
    /// s until everybody is there and has a train; then it measures for --seconds
    #[arg(long, default_value_t = 40.0)]
    warmup: f64,
    #[arg(long, default_value_t = 60.0)]
    seconds: f64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

/// What all players share.
struct Common {
    args: Args,
    map: Arc<MapData>,
    trips: HashMap<String, Arc<mp_server::gamedata::Timetable>>,
    map_check: String,
    /// places on platforms, m
    places: Vec<[f64; 2]>,
    start: Instant,
    drivers: Mutex<HashMap<u16, Truth>>,
    results: Mutex<Results>,
}

impl Common {
    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn measures(&self) -> bool {
        (self.args.warmup..self.args.warmup + self.args.seconds).contains(&self.now())
    }
}

/// Where a driver's train really is.
#[derive(Default)]
struct Truth {
    /// the way it has driven, at the start of each segment
    starts: HashMap<SegId, f64>,
    odo: f64,
    speed: f64,
    at: f64,
    horn: f64,
}

#[derive(Default)]
struct Results {
    datagrams: u64,
    bytes: u64,
    duplicates: u64,
    pings: Vec<f64>,
    shown_near: Vec<f64>,
    shown_far: Vec<f64>,
    step_near: Vec<f64>,
    step_far: Vec<f64>,
    horns: Vec<f64>,
    /// s until a player who wanted a train had one
    waits: Vec<f64>,
    /// players who wanted a train and had none at the end
    without: u64,
    driven: f64,
    stops: u64,
    refused: u64,
    given_back: BTreeMap<&'static str, u64>,
    lost: Vec<String>,
}

#[derive(Default, Clone)]
struct Train {
    segment: SegId,
    distance: f64,
    speed: f64,
    accel: f64,
    valid_at: f64,
    time: i64,
    known: bool,
    driver: u16,
    hidden: bool,
    doors: bool,
    trip: String,
    stop: usize,
    length: f64,
    platforms: HashMap<(String, usize), String>,
    routes: HashSet<String>,
}

/// As MP_PuppetController.moved.
fn moved(speed: f64, accel: f64, time: f64) -> f64 {
    let time = time.max(0.0);
    if speed <= 0.0 || accel == 0.0 {
        return speed * time;
    }
    let t = if accel < 0.0 { time.min(speed / -accel) } else { time.min(0.5) };
    let way = speed * t + 0.5 * accel * t * t;
    if accel > 0.0 {
        way + (speed + accel * t) * (time - t)
    } else {
        way
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Drive,
    Ride,
    Walk,
}

struct Drive {
    train: u16,
    path: Vec<SegId>,
    /// (trip, stop) the path leads to, its length, and how far along it the train is
    goal: (String, usize),
    /// which of a platform's two stop marks it uses
    direction: usize,
    length: f64,
    along: f64,
    /// distance on the first segment of the path where it began
    from: f64,
    odo: f64,
    speed: f64,
    accel: f64,
    doors: bool,
    was_here: bool,
    wait_until: f64,
    moved_at: f64,
}

struct Player {
    common: Arc<Common>,
    role: Role,
    rng: StdRng,
    router: Router,
    id: u16,
    out: Vec<Vec<u8>>,
    // the reliable channel
    next_send: u16,
    next_recv: u16,
    pending: BTreeMap<u16, (Vec<u8>, f64)>,
    held: HashMap<u16, (u8, Data)>,
    // the server's clock: ms = own s * 1000 + offset
    offset: f64,
    best_ping: f64,
    pings: HashMap<u16, f64>,
    ping_seq: u16,
    trains: HashMap<u16, Train>,
    drive: Option<Drive>,
    asked: Option<(u16, f64)>,
    wants_since: f64,
    next_try: f64,
    riding: Option<u16>,
    at: [f64; 2],
    heading: f64,
    walks: bool,
    walk_until: f64,
    avatar_seq: u16,
    doors_seq: u16,
    interest: Vec<(u16, i64)>,
    /// when what is due next: report, avatar, doors, gauges, interest, look at the trains, ping, input
    due: [f64; 8],
    horn: (f64, bool),
}

const REPORT: usize = 0;
const AVATAR: usize = 1;
const DOORS: usize = 2;
const GAUGES: usize = 3;
const INTEREST: usize = 4;
const LOOK: usize = 5;
const PING: usize = 6;
const INPUT: usize = 7;

impl Player {
    fn send(&mut self, t: u8, d: Data) {
        self.out.push(encode(t, &d, None).unwrap());
    }

    fn send_reliable(&mut self, t: u8, d: Data) {
        let seq = self.next_send;
        self.next_send = seq.wrapping_add(1);
        let bytes = encode(t, &d, Some(seq)).unwrap();
        self.pending.insert(seq, (bytes.clone(), self.common.now()));
        self.out.push(bytes);
    }

    fn server_ms(&self) -> i64 {
        (self.common.now() * 1000.0 + self.offset) as i64 & 0xFFFF_FFFF
    }

    fn is_due(&mut self, what: usize, now: f64, every: f64) -> bool {
        if now < self.due[what] {
            return false;
        }
        self.due[what] = (self.due[what] + every).max(now);
        true
    }

    // -- receiving -------------------------------------------------------------------------

    fn on_datagram(&mut self, datagram: &[u8]) {
        if self.common.measures() {
            let mut r = self.common.results.lock().unwrap();
            r.datagrams += 1;
            r.bytes += datagram.len() as u64;
        }
        let Ok((t, seq, data)) = unframe(datagram).and_then(decode) else {
            self.common.results.lock().unwrap().lost.push("bad datagram".into());
            return;
        };
        let Some(seq) = seq else { return self.on_message(t, data) };
        self.send(msg::ACK, Data::new().with("seq", seq));
        if seq_diff(seq, self.next_recv) < 0 {
            self.common.results.lock().unwrap().duplicates += 1;
            return;
        }
        self.held.insert(seq, (t, data));
        while let Some((t, data)) = self.held.remove(&self.next_recv) {
            self.next_recv = self.next_recv.wrapping_add(1);
            self.on_message(t, data);
        }
    }

    fn on_message(&mut self, t: u8, d: Data) {
        let now = self.common.now();
        match t {
            msg::ACK => {
                self.pending.remove(&(d.int("seq") as u16));
            }
            msg::PONG => {
                let Some(sent) = self.pings.remove(&(d.int("seq") as u16)) else { return };
                let ping = now - sent;
                if ping <= self.best_ping {
                    self.best_ping = ping;
                    self.offset = d.num("serverTime") + 0.5 - (sent + ping / 2.0) * 1000.0;
                }
                if self.common.measures() {
                    self.common.results.lock().unwrap().pings.push(ping * 1000.0);
                }
            }
            msg::TRAIN_STATES => {
                let time = d.int("serverTime");
                for s in d.list("trains") {
                    self.on_position(s.int("id") as u16, s, time - s.int("age"));
                }
            }
            msg::TRAIN_MOTION => self.on_position(d.int("trainId") as u16, &d, d.int("time")),
            msg::TRAIN_SPAWN => {
                let train = Train {
                    hidden: d.int("hidden") != 0,
                    length: d.num("length"),
                    trip: d.str("tripKey").into(),
                    stop: d.int("stopIndex") as usize,
                    ..Train::default()
                };
                self.trains.insert(d.int("trainId") as u16, train);
            }
            msg::TRAIN_REMOVE => {
                self.trains.remove(&(d.int("trainId") as u16));
            }
            msg::TAKEOVER_REPLY => self.on_reply(&d),
            msg::TRAIN_VEHICLE => {
                let is_press = d.list("entries").iter().any(|e| e.str("key") == "horn" && e.num("num") > 0.0);
                if is_press && self.common.measures() {
                    let at = self.common.drivers.lock().unwrap().get(&(d.int("trainId") as u16)).map(|t| t.horn);
                    if let Some(at) = at {
                        self.common.results.lock().unwrap().horns.push((now - at) * 1000.0);
                    }
                }
            }
            msg::JOIN_REJECT => {
                self.common.results.lock().unwrap().lost.push(d.str("reason").into());
            }
            _ => {
                let Some(train) = self.trains.get_mut(&(d.int("trainId") as u16)) else { return };
                match t {
                    msg::TRAIN_STOP => {
                        train.doors = d.int("doors") != 0;
                        train.trip = d.str("tripKey").into();
                        train.stop = d.int("stopIndex") as usize;
                    }
                    msg::TRAIN_DEPART => train.doors = false,
                    msg::TRAIN_CONTROL => train.driver = d.int("playerId") as u16,
                    msg::TRAIN_PLATFORM => {
                        train.platforms.insert((d.str("tripKey").into(), d.int("stopIndex") as usize), d.str("platform").into());
                    }
                    msg::ROUTE_SET => {
                        train.routes.insert(d.str("signal").into());
                    }
                    msg::ROUTE_CANCEL => {
                        train.routes.remove(d.str("signal"));
                    }
                    _ => {}
                }
            }
        }
    }

    /// Distance from one place to another a little further on, or None.
    fn way(&self, from: (SegId, f64), to: (SegId, f64)) -> Option<f64> {
        if from.0 == to.0 {
            return Some(to.1 - from.1);
        }
        let mut open = VecDeque::from([(from.0, -from.1, 0)]);
        while let Some((seg, s, hops)) = open.pop_front() {
            let segment = self.common.map.segments.get(&seg)?;
            for &next in &segment.next {
                if next == to.0 {
                    return Some(s + segment.length + to.1);
                }
                if hops < 4 {
                    open.push_back((next, s + segment.length, hops + 1));
                }
            }
        }
        None
    }

    fn on_position(&mut self, id: u16, s: &Data, time: i64) {
        let (now, server_now) = (self.common.now(), self.server_ms());
        let Some(old) = self.trains.get(&id).cloned() else { return };
        if old.known && time < old.time {
            return;
        }
        let age = ((server_now - time) as f64 / 1000.0).clamp(0.0, 1.5);
        let new = (s.int("segment"), s.num("distance"));
        if self.common.measures() && old.known && old.driver == 0 && time > old.time {
            let expected = moved(old.speed, old.accel, (time - old.time) as f64 / 1000.0);
            if let (Some(way), Some(p)) = (self.way((old.segment, old.distance), new), self.common.map.position(new.0, new.1)) {
                let near = (p[0] - self.at[0]).hypot(p[1] - self.at[1]) <= SEEN;
                let mut r = self.common.results.lock().unwrap();
                let list = if near { &mut r.step_near } else { &mut r.step_far };
                list.push((way - expected).abs());
            }
        }
        let train = self.trains.get_mut(&id).unwrap();
        (train.segment, train.distance) = new;
        (train.speed, train.accel) = (s.num("speed"), s.num("accel"));
        (train.time, train.valid_at, train.known) = (time, now - age, true);
    }

    fn on_reply(&mut self, d: &Data) {
        let now = self.common.now();
        let id = d.int("trainId") as u16;
        self.asked = None;
        let Some(t) = self.trains.get(&id).filter(|_| d.int("ok") == 1) else {
            self.common.results.lock().unwrap().refused += 1;
            self.next_try = now + 2.5;
            return;
        };
        self.common.results.lock().unwrap().waits.push(now - self.wants_since);
        let drive = Drive {
            train: id,
            path: vec![t.segment],
            goal: (t.trip.clone(), t.stop), // where it stands
            direction: self.direction(t),
            length: 0.0,
            along: 0.0,
            from: t.distance,
            odo: 0.0,
            speed: 0.0,
            accel: 0.0,
            doors: true,
            was_here: true,
            wait_until: 0.0,
            moved_at: now,
        };
        self.common.drivers.lock().unwrap().insert(id, Truth { starts: HashMap::from([(drive.path[0], -drive.from)]), at: now, ..Truth::default() });
        self.drive = Some(drive);
        // everything that can be seen of the train, once
        for level in [1, 2] {
            let entries = (0..40).map(|i| entry(1 + i % 6, &format!("kF{}:i:switch{i}", 1 + i % 2), (i % 3) as f64)).collect();
            self.send_vehicle(id, level, entries);
        }
        self.send_doors(true);
    }

    // -- driving ---------------------------------------------------------------------------

    fn send_vehicle(&mut self, train: u16, level: i64, entries: Vec<Data>) {
        self.send_reliable(msg::PLAYER_VEHICLE, Data::new().with("trainId", train).with("level", level).with("entries", Val::List(entries)));
    }

    fn front(&self, d: &Drive) -> (SegId, f64) {
        let mut s = -d.from;
        for &seg in &d.path {
            let length = self.router.length(seg);
            if d.along <= s + length {
                return (seg, d.along - s);
            }
            s += length;
        }
        let last = *d.path.last().unwrap();
        (last, self.router.length(last))
    }

    fn send_doors(&mut self, changed: bool) {
        let Some(d) = &self.drive else { return };
        let (seg, dist) = self.front(d);
        let bits = if d.doors { 7 } else { 0 };
        let cars = (0..6).map(|_| Data::new().with("unlocked", i64::from(d.doors)).with("left", bits).with("right", 0)).collect();
        self.doors_seq = self.doors_seq.wrapping_add(1);
        let data = Data::new()
            .with("trainId", d.train)
            .with("seq", self.doors_seq)
            .with("segment", seg)
            .with("distance", dist)
            .with("cars", Val::List(cars));
        if changed {
            self.send_reliable(msg::PLAYER_DOORS, data);
        } else {
            self.send(msg::PLAYER_DOORS, data);
        }
    }

    fn look_for_a_train(&mut self, now: f64) {
        if self.asked.is_some_and(|(_, at)| now - at < 5.0) || now < self.next_try {
            return;
        }
        let stands = |t: &Train| t.known && t.driver == 0 && !t.hidden && t.doors && t.speed < 0.05;
        let has_way = |t: &Train| self.common.trips.get(&t.trip).is_some_and(|trip| t.stop + 3 < trip.stops.len());
        let mut ids: Vec<u16> = self.trains.iter().filter(|(_, t)| stands(t) && has_way(t)).map(|(id, _)| *id).collect();
        ids.sort_unstable();
        self.next_try = now + 1.0;
        if ids.is_empty() {
            return;
        }
        let id = ids[self.rng.gen_range(0..ids.len())];
        self.asked = Some((id, now));
        self.send_reliable(msg::TAKEOVER_REQUEST, Data::new().with("trainId", id));
    }

    fn give_back(&mut self, why: &'static str, now: f64) {
        if let Some(d) = self.drive.take() {
            self.send_reliable(msg::HANDBACK, Data::new().with("trainId", d.train));
            self.common.drivers.lock().unwrap().remove(&d.train);
        }
        *self.common.results.lock().unwrap().given_back.entry(why).or_default() += 1;
        (self.wants_since, self.next_try) = (now, now + 3.0);
    }

    fn stop_mark(&self, t: &Train, direction: usize) -> Option<(SegId, f64)> {
        let stop = self.common.trips.get(&t.trip)?.stops.get(t.stop.checked_sub(1)?)?;
        let platform = t.platforms.get(&(t.trip.clone(), t.stop)).or(stop.platform.as_ref())?;
        self.router.stop_position(&stop.station, platform, direction, Some(t.length))
    }

    /// The direction whose stop mark a train that stands at its stop is at.
    fn direction(&self, t: &Train) -> usize {
        let off = |d| self.stop_mark(t, d).filter(|p| p.0 == t.segment).map_or(f64::INFINITY, |p| (p.1 - t.distance).abs());
        if off(2) < off(1) {
            2
        } else {
            1
        }
    }

    /// The way to the stop the train goes to now. None: not without changing ends.
    fn way_to_stop(&self, t: &Train, front: (SegId, f64), direction: usize) -> Option<(f64, Vec<SegId>)> {
        self.stop_mark(t, direction)
            .into_iter()
            .filter_map(|pos| if pos.0 == front.0 && (pos.1 - front.1).abs() < 2.0 { Some((0.0, Arc::new(vec![front.0]))) } else { self.router.path(front, pos) })
            .filter(|p| p.0 < 6000.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(length, path)| (length, path.to_vec()))
    }

    fn step_drive(&mut self, now: f64) {
        let Some(mut d) = self.drive.take() else { return };
        let gone = self.trains.get(&d.train).is_none_or(|t| t.driver != self.id && now - d.moved_at > 5.0);
        if gone {
            self.common.drivers.lock().unwrap().remove(&d.train);
            *self.common.results.lock().unwrap().given_back.entry("taken away").or_default() += 1;
            (self.wants_since, self.next_try) = (now, now + 3.0);
            return;
        }
        let t = self.trains[&d.train].clone();
        let mut doors_changed = false;
        if d.goal != (t.trip.clone(), t.stop) {
            // its next stop: the server lets it go
            let front = self.front(&d);
            let Some((length, path)) = self.way_to_stop(&t, front, d.direction) else {
                self.drive = Some(d);
                return self.give_back("changes ends", now);
            };
            d.goal = (t.trip.clone(), t.stop);
            (d.path, d.length, d.from, d.along) = (path, length, front.1, 0.0);
            if length > 1.0 {
                doors_changed = d.doors;
                d.wait_until = if d.doors { now + 4.0 } else { now };
                (d.doors, d.was_here, d.moved_at) = (false, false, now);
            }
            let mut drivers = self.common.drivers.lock().unwrap();
            let truth = drivers.entry(d.train).or_default();
            truth.starts.extend(self.router.along(d.from, &d.path).map(|(seg, s, _)| (seg, d.odo + s)));
        }
        let mut limit = d.length - d.along;
        if limit < 0.5 && d.speed < 0.05 {
            d.moved_at = now;
            if !d.was_here {
                (d.was_here, d.doors, doors_changed) = (true, true, true);
                self.common.results.lock().unwrap().stops += 1;
            }
            limit = 0.0;
        }
        for (seg, s, _) in self.router.along(d.from, &d.path) {
            for &i in self.common.map.signals_by_segment.get(&seg).map_or(&[][..], |v| v.as_slice()) {
                let signal = &self.common.map.signals[i];
                let ahead = s + signal.distance - d.along;
                if !signal.routes.is_empty() && ahead > 0.0 && !t.routes.contains(&signal.id) {
                    limit = limit.min(ahead - 5.0);
                }
            }
        }
        if now < d.wait_until {
            limit = 0.0;
        }
        let most = V_MAX.min((2.0 * 0.9 * limit.max(0.0)).sqrt());
        let before = d.speed;
        d.speed = most.min(d.speed + 1.0 * STEP).max(if limit > 0.0 { 0.0f64.max(d.speed - 1.3 * STEP) } else { 0.0 });
        let ds = ((before + d.speed) / 2.0 * STEP).min(limit.max(0.0));
        if ds < 1e-4 {
            d.speed = 0.0;
        }
        d.accel = (d.speed - before) / STEP;
        let old = d.along;
        d.along += ds;
        d.odo += ds;
        if ds > 0.001 {
            d.moved_at = now;
            // a signal behind the train is at stop again
            for (seg, s, _) in self.router.along(d.from, &d.path) {
                for &i in self.common.map.signals_by_segment.get(&seg).map_or(&[][..], |v| v.as_slice()) {
                    let signal = &self.common.map.signals[i];
                    if (old..d.along).contains(&(s + signal.distance)) {
                        self.trains.get_mut(&d.train).unwrap().routes.remove(&signal.id);
                    }
                }
            }
        }
        {
            let mut drivers = self.common.drivers.lock().unwrap();
            let truth = drivers.entry(d.train).or_default();
            (truth.odo, truth.speed, truth.at) = (d.odo, d.speed, now);
        }
        if self.common.measures() {
            self.common.results.lock().unwrap().driven += ds;
        }
        let front = self.front(&d);
        if let Some(p) = self.common.map.position(front.0, front.1) {
            self.at = p;
        }
        let moving = d.speed > 0.01;
        let (train, speed, accel, doors, stuck) = (d.train, d.speed, d.accel, d.doors, now - d.moved_at > STUCK);
        let set_off = moving != (before > 0.01);
        self.drive = Some(d);
        if stuck {
            return self.give_back("stuck", now);
        }
        if self.is_due(REPORT, now, if moving { 0.05 } else { 0.1 }) || set_off {
            let data = Data::new()
                .with("trainId", train)
                .with("segment", front.0)
                .with("distance", front.1)
                .with("speed", speed)
                .with("doors", i64::from(doors))
                .with("time", self.server_ms())
                .with("accel", accel);
            self.send(msg::PLAYER_TRAIN, data);
        }
        if doors_changed {
            self.send_doors(true);
            self.send_vehicle(train, 1, vec![entry(1, "il", 1.0), entry(1, "pis", 2.0)]);
            self.due[DOORS] = now + 1.0;
        } else if self.is_due(DOORS, now, 1.0) {
            self.send_doors(false);
        }
        if moving && self.is_due(GAUGES, now, 0.25) {
            let names = ["kF1:g:Speedometer", "kF1:g:BrakePipe", "kF1:g:BrakeCylinder", "kF1:g:Ammeter"];
            let entries = names.iter().map(|n| entry(1, n, self.rng.gen::<f64>())).collect();
            self.send_vehicle(train, 2, entries);
        }
        if now >= self.horn.0 {
            let pressed = !self.horn.1;
            self.horn = (now + if pressed { 0.6 } else { self.rng.gen_range(10.0..25.0) }, pressed);
            if pressed {
                self.common.drivers.lock().unwrap().entry(train).or_default().horn = now;
            }
            self.send_vehicle(train, 1, vec![entry(1, "horn", f64::from(u8::from(pressed)))]);
        }
    }

    // -- riding, walking -------------------------------------------------------------------

    fn step_place(&mut self, now: f64) {
        if self.is_due(LOOK, now, 1.0) && self.role == Role::Ride {
            // in a player's train if there is one: the first ones have most
            let gone = self.riding.is_none_or(|id| self.trains.get(&id).is_none_or(|t| t.driver == 0));
            if gone {
                let mut driven: Vec<u16> = self.trains.iter().filter(|(_, t)| t.driver != 0 && t.known).map(|(id, _)| *id).collect();
                driven.sort_unstable();
                if !driven.is_empty() {
                    let n = if self.rng.gen_bool(self.common.args.together) { 0 } else { self.rng.gen_range(0..driven.len()) };
                    self.riding = Some(driven[n]);
                }
            }
        }
        if let Some(t) = self.riding.and_then(|id| self.trains.get(&id)) {
            if let Some(p) = self.common.map.position(t.segment, t.distance) {
                self.at = p;
            }
        }
        if now >= self.walk_until {
            // on foot mostly walking, in a train mostly standing
            self.walks = self.rng.gen_bool(match self.role {
                Role::Walk => 0.6,
                Role::Ride => 0.2,
                Role::Drive => 0.0,
            });
            self.walk_until = now + self.rng.gen_range(3.0..10.0);
            self.heading = self.rng.gen_range(0.0..std::f64::consts::TAU);
        }
        if self.walks && self.role == Role::Walk {
            self.at[0] += 1.4 * STEP * self.heading.cos();
            self.at[1] += 1.4 * STEP * self.heading.sin();
        }
        if self.is_due(AVATAR, now, if self.walks { 0.1 } else { 1.0 }) {
            self.avatar_seq = self.avatar_seq.wrapping_add(1);
            let train = self.drive.as_ref().map(|d| d.train).or(self.riding);
            let state = match (self.role, train) {
                (_, None) => 1,
                (Role::Drive, _) => 3,
                _ => 2,
            };
            let data = Data::new()
                .with("seq", self.avatar_seq)
                .with("state", state)
                .with("x", self.at[0])
                .with("y", self.at[1])
                .with("yaw", self.heading.to_degrees())
                .with("speed", if self.walks { 1.4 } else { 0.0 })
                .with("trainId", train.unwrap_or(0))
                .with("car", 1);
            self.send(msg::PLAYER_AVATAR, data);
        }
    }

    fn step_others(&mut self, now: f64) {
        let near = |p: &Player, t: &Train| {
            let at = p.common.map.position(t.segment, t.distance)?;
            Some((at[0] - p.at[0]).hypot(at[1] - p.at[1]))
        };
        if self.is_due(INTEREST, now, 0.5) {
            let driven = self.trains.iter().filter(|(_, t)| t.known && t.driver != 0 && t.driver != self.id);
            let mut list: Vec<(u16, i64)> = driven
                .filter_map(|(id, t)| match near(self, t)? {
                    m if m <= CABS => Some((*id, 2)),
                    m if m <= BODIES => Some((*id, 1)),
                    _ => None,
                })
                .collect();
            list.sort_unstable();
            if list != self.interest {
                let trains = list.iter().map(|(id, level)| Data::new().with("id", *id).with("level", *level)).collect();
                self.send_reliable(msg::INTEREST, Data::new().with("trains", Val::List(trains)));
                self.interest = list;
            }
        }
        if self.common.measures() && (now / STEP) as u64 % 4 == 0 {
            let drivers = self.common.drivers.lock().unwrap();
            let mut results = self.common.results.lock().unwrap();
            for (id, t) in self.trains.iter().filter(|(_, t)| t.known && t.driver != 0 && t.driver != self.id) {
                let Some(truth) = drivers.get(id) else { continue };
                let Some(start) = truth.starts.get(&t.segment) else { continue };
                let shown = start + t.distance + moved(t.speed, t.accel, now - t.valid_at);
                let error = (shown - truth.odo - truth.speed * (now - truth.at)).abs();
                let seen = self.interest.iter().any(|(i, _)| i == id);
                if seen { &mut results.shown_near } else { &mut results.shown_far }.push(error);
            }
        }
    }

    fn step(&mut self, now: f64) {
        for (bytes, sent) in self.pending.values_mut() {
            if now - *sent > 0.5 {
                *sent = now;
                self.out.push(bytes.clone());
            }
        }
        if self.is_due(PING, now, if self.ping_seq < 8 { 0.25 } else { 1.0 }) {
            self.ping_seq = self.ping_seq.wrapping_add(1);
            self.pings.insert(self.ping_seq, now);
            let rtt = if self.best_ping < 1.0 { (self.best_ping * 1000.0).max(1.0) } else { 0.0 };
            self.send(msg::PING, Data::new().with("seq", self.ping_seq).with("clientTime", (now * 1000.0) as i64).with("rtt", rtt));
        }
        if self.is_due(INPUT, now, 20.0) {
            self.send_reliable(msg::PLAYER_STATE, Data::new().with("state", 2));
        }
        if self.role == Role::Drive {
            if self.drive.is_none() {
                self.look_for_a_train(now);
            }
            self.step_drive(now);
        }
        self.step_place(now);
        self.step_others(now);
    }
}

fn entry(car: i64, key: &str, num: f64) -> Data {
    Data::new().with("car", car).with("key", key).with("num", num).with("text", "")
}

async fn play(common: Arc<Common>, index: usize) -> Result<(), String> {
    let args = &common.args;
    tokio::time::sleep(Duration::from_secs_f64(index as f64 * 0.15)).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(args.server.as_str()).await.map_err(|e| e.to_string())?;
    if let tokio_tungstenite::MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_nodelay(true);
    }
    let nonce = 1000 + index as i64;
    let join = Data::new()
        .with("nonce", nonce)
        .with("version", PROTOCOL_VERSION)
        .with("playerName", format!("Load {index}"))
        .with("mapName", args.map.as_str())
        .with("modVersion", mp_proto::version::MIN_MOD_VERSION)
        .with("mapCheck", common.map_check.as_str());
    ws.send(Message::Binary(encode(msg::JOIN_REQUEST, &join, None).unwrap().into())).await.map_err(|e| e.to_string())?;

    // the map loads: what comes in waits in the socket, as far as it fits
    let mut waiting: Vec<Vec<u8>> = Vec::new();
    let (mut size, mut id) = (0, 0);
    let mut sent_loading = false;
    let loaded = common.now() + args.loading;
    while common.now() < loaded {
        let Ok(m) = tokio::time::timeout(Duration::from_millis(50), ws.next()).await else { continue };
        let Some(Ok(m)) = m else { return Err("closed while loading".into()) };
        let Message::Binary(b) = m else { continue };
        if id == 0 {
            if let Ok((msg::JOIN_ACCEPT, _, d)) = unframe(&b).and_then(decode) {
                id = d.int("playerId") as u16;
            } else if let Ok((msg::JOIN_REJECT, _, d)) = unframe(&b).and_then(decode) {
                return Err(d.str("reason").into());
            }
        }
        if id != 0 && !sent_loading {
            sent_loading = true;
            let d = encode(msg::PLAYER_STATE, &Data::new().with("state", 1), Some(0)).unwrap();
            ws.send(Message::Binary(d.into())).await.map_err(|e| e.to_string())?;
        }
        if size + b.len() <= SOCKET {
            size += b.len();
            waiting.push(b.to_vec());
        }
    }
    if id == 0 {
        return Err("no answer to the join".into());
    }

    let mut rng = StdRng::seed_from_u64(args.seed * 1000 + index as u64);
    // spread evenly, whatever the number of players
    let share = (index as f64 * 0.618_034 + 0.01).fract();
    let role = if share < args.drive { Role::Drive } else if share < args.drive + args.ride { Role::Ride } else { Role::Walk };
    let place = if rng.gen_bool(args.together) { 0 } else { rng.gen_range(0..common.places.len()) };
    let now = common.now();
    let mut p = Player {
        role,
        router: Router::new(common.map.clone()),
        id,
        out: Vec::new(),
        next_send: 1,
        next_recv: 0,
        pending: BTreeMap::new(),
        held: HashMap::new(),
        offset: 0.0,
        best_ping: f64::INFINITY,
        pings: HashMap::new(),
        ping_seq: 0,
        trains: HashMap::new(),
        drive: None,
        asked: None,
        wants_since: now,
        next_try: now + 3.0,
        riding: None,
        at: common.places[place],
        heading: 0.0,
        walks: false,
        walk_until: 0.0,
        avatar_seq: 0,
        doors_seq: 0,
        interest: Vec::new(),
        due: [now; 8],
        horn: (now + rng.gen_range(5.0..25.0), false),
        rng,
        common: common.clone(),
    };
    p.send_reliable(msg::PLAYER_KEY, Data::new().with("key", format!("{index:032x}")));
    p.send_reliable(msg::PLAYER_STATE, Data::new().with("state", 0));
    p.send_reliable(msg::PLAYER_LOOK, Data::new().with("character", "MH_Lucas"));
    for d in waiting {
        p.on_datagram(&d);
    }
    let end = args.warmup + args.seconds;
    let mut steps = tokio::time::interval(Duration::from_secs_f64(STEP));
    while common.now() < end {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Binary(b))) => p.on_datagram(&b),
                Some(Ok(Message::Close(_))) | None => return Err(format!("the server closed the connection at {:.0} s", common.now())),
                Some(Err(e)) => return Err(e.to_string()),
                Some(Ok(_)) => {}
            },
            _ = steps.tick() => p.step(common.now()),
        }
        for d in std::mem::take(&mut p.out) {
            ws.feed(Message::Binary(d.into())).await.map_err(|e| e.to_string())?;
        }
        ws.flush().await.map_err(|e| e.to_string())?;
    }
    if p.role == Role::Drive && p.drive.is_none() {
        common.results.lock().unwrap().without += 1;
    }
    tokio::time::sleep(Duration::from_secs(2)).await; // the server is asked before they leave
    let _ = ws.close(None).await;
    Ok(())
}

fn spread(mut v: Vec<f64>) -> serde_json::Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v.get(((v.len() as f64 * q) as usize).min(v.len().saturating_sub(1))).map(|x| (x * 1000.0).round() / 1000.0);
    json!({"n": v.len(), "p50": at(0.5), "p95": at(0.95), "p99": at(0.99), "max": at(1.0)})
}

async fn run(args: Args) -> Result<(), String> {
    let path = maps::find_export(&args.map, &args.data_dir).ok_or("no map export")?;
    let map = Arc::new(MapData::load(&path)?);
    let data = GameData::load(&maps::find_data(&args.map, &args.data_dir).ok_or("no game data")?)?;
    let mut trips = HashMap::new();
    let mut platforms = std::collections::BTreeSet::new();
    for t in data.timetables.values() {
        trips.insert(t.game_key(), t.clone());
        if !t.hidden && !t.is_service_run {
            platforms.extend(t.stops.iter().filter(|s| s.open_doors).filter_map(|s| Some((s.station.clone(), s.platform.clone()?))));
        }
    }
    let router = Router::new(map.clone());
    let places: Vec<[f64; 2]> =
        platforms.iter().filter_map(|(s, p)| router.stop_position(s, p, 1, None)).filter_map(|(seg, d)| map.position(seg, d)).collect();
    if places.is_empty() {
        return Err("no platforms".into());
    }
    // the ones who meet do so in the middle of the map
    let mid = [0, 1].map(|i| places.iter().map(|p| p[i]).sum::<f64>() / places.len() as f64);
    let mut places = places;
    places.sort_by(|a, b| (a[0] - mid[0]).hypot(a[1] - mid[1]).total_cmp(&(b[0] - mid[0]).hypot(b[1] - mid[1])));
    let common = Arc::new(Common {
        map_check: if args.map.starts_with("mods.") { mapcheck::timetables(&data) } else { String::new() },
        map,
        trips,
        places,
        start: Instant::now(),
        drivers: Mutex::default(),
        results: Mutex::default(),
        args,
    });
    println!("ready");
    let players: Vec<_> = (0..common.args.players).map(|i| tokio::spawn(play(common.clone(), i))).collect();
    for p in players {
        if let Err(e) = p.await.map_err(|e| e.to_string()).and_then(|r| r) {
            common.results.lock().unwrap().lost.push(e);
        }
    }
    let r = std::mem::take(&mut *common.results.lock().unwrap());
    let per = common.args.seconds * common.args.players as f64;
    println!(
        "{}",
        json!({
            "datagrams": r.datagrams as f64 / per,
            "bytes": r.bytes as f64 / per,
            "duplicates": r.duplicates,
            "ping_ms": spread(r.pings),
            "shown_near": spread(r.shown_near),
            "shown_far": spread(r.shown_far),
            "step_near": spread(r.step_near),
            "step_far": spread(r.step_far),
            "horn_ms": spread(r.horns),
            "wait_s": spread(r.waits),
            "without_train": r.without,
            "km_driven": (r.driven / 100.0).round() / 10.0,
            "stops": r.stops,
            "refused": r.refused,
            "given_back": r.given_back,
            "lost": r.lost,
        })
    );
    Ok(())
}

fn main() -> ExitCode {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    match rt.block_on(run(Args::parse())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
