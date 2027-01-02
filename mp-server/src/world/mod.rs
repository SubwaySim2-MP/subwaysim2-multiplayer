//! The world a server hosts: clock and AI traffic, plus what clients need to know about it.
//!
//! The world sends nothing itself: update(), welcome() and the player calls return the
//! messages for the server to send (`Out`).

pub mod clearance;
pub mod clock;
pub mod crossings;
pub mod recorder;
pub mod relay;
pub mod routing;
pub mod selfblock;
pub mod signalcheck;
pub mod signalspeed;
pub mod states;
pub mod traffic;
pub mod uses;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use mp_proto::{msg, Data, Val};

use crate::gamedata::GameData;
use crate::mapdata::MapData;
use clock::WorldClock;
use relay::Relay;
use states::{Told, TrainState, Viewer};
use traffic::{Doors, Offence, State, Traffic};
use uses::Uses;

pub const TICK: f64 = 0.2; // s real time between simulation updates and state messages
pub const MAX_SUBSTEP: f64 = 0.5; // s simulated per traffic step
pub const CLOCK_INTERVAL: f64 = 1.0; // s real time between WORLD_CLOCK messages
pub const DOORS_INTERVAL: f64 = 1.0; // s real time between repeats of the player trains' doors
pub const STATES_PER_MESSAGE: usize = 60; // trains per TRAIN_STATES datagram (21 bytes each: under 1300)
pub const REPORT_LATE_MAX: i64 = 1000; // ms a player's position report may have travelled; older: its time is wrong
const ACCEL_MAX: f64 = 2.0; // m/s2 told of AI trains (they start and stop at once at a tick)

/// The game's EWeatherPreset (Environment.lua)
pub const WEATHER_PRESETS: &[(&str, u8)] = &[
    ("ClearSky", 1),
    ("PartlyCloudy", 2),
    ("Cloudy", 3),
    ("Overcast", 4),
    ("Foggy", 5),
    ("LightRain", 6),
    ("HeavyRain", 7),
    ("Thunderstorm", 8),
    ("LightSnow", 9),
    ("HeavySnow", 10),
    ("Blizzard", 11),
    ("SaharaSand", 12),
];

/// Preset number from a name (case ignored) or a number; None if unknown.
pub fn weather_preset(text: &str) -> Option<u8> {
    let text = text.trim();
    if let Ok(n) = text.parse::<u8>() {
        return WEATHER_PRESETS.iter().any(|p| p.1 == n).then_some(n);
    }
    WEATHER_PRESETS.iter().find(|p| p.0.eq_ignore_ascii_case(text)).map(|p| p.1)
}

pub fn weather_name(preset: u8) -> String {
    WEATHER_PRESETS.iter().find(|p| p.1 == preset).map(|p| p.0.to_string()).unwrap_or_else(|| preset.to_string())
}

pub fn weather_names() -> String {
    WEATHER_PRESETS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
}

/// A message for the clients.
#[derive(Debug, Clone)]
pub struct Out {
    pub t: u8,
    pub data: Data,
    pub reliable: bool,
    /// only to these players (None: everyone)
    pub to: Option<Vec<u16>>,
}

/// Where a player's train was at `time` (ms, `World::server_ms`), as its driver reported it.
#[derive(Debug, Clone, Copy)]
struct Motion {
    time: i64,
    segment: i64,
    distance: f64,
    speed: f64,
    accel: f64,
}

impl Out {
    fn reliable(t: u8, data: Data) -> Self {
        Out { t, data, reliable: true, to: None }
    }
    fn unreliable(t: u8, data: Data) -> Self {
        Out { t, data, reliable: false, to: None }
    }
    fn reliable_to(t: u8, data: Data, to: Vec<u16>) -> Self {
        Out { t, data, reliable: true, to: Some(to) }
    }
}

pub struct World {
    pub traffic: Traffic,
    pub weather: u8,
    last: Option<Instant>,
    next_clock: Option<Instant>,
    server_start: Instant,
    /// doors, lights and cabs of player trains (doors repeated every DOORS_INTERVAL)
    relay: Relay,
    /// what players did with the trains nobody drives
    uses: Uses,
    next_doors: Option<Instant>,
    /// the player trains' newest reports: more exact than the simulation, which takes them
    /// over at its next tick
    motions: HashMap<u16, Motion>,
    /// every train at the last tick
    told: HashMap<u16, Told>,
    ticks: u64,
}

impl World {
    /// `data` must have had mark_off_map called with this map (`off_map` its result).
    pub fn new(
        map: Arc<MapData>,
        data: Arc<GameData>,
        off_map: Vec<String>,
        start_day: i64,
        start_minute: f64,
        timescale: f64,
        density: i64,
        weather: u8,
    ) -> Self {
        let clock = WorldClock::new(start_day, start_minute, timescale);
        let seed = rand::random(); // other trains and car numbers after every restart
        Self {
            traffic: Traffic::new(map, data, clock, density, seed, off_map),
            weather,
            last: None,
            next_clock: None,
            server_start: Instant::now(),
            relay: Relay::default(),
            uses: Uses::default(),
            next_doors: None,
            motions: HashMap::new(),
            told: HashMap::new(),
            ticks: 0,
        }
    }

    /// The time `server_ms` counts from: the server's PONGs must use it too, the clients
    /// compare the two.
    pub fn server_start(&self) -> Instant {
        self.server_start
    }

    /// The server's clock in ms, as in serverTime (which is a u32 of it).
    fn server_ms(&self, now: Instant) -> i64 {
        now.saturating_duration_since(self.server_start).as_millis() as i64
    }

    pub fn clock(&self) -> &WorldClock {
        &self.traffic.clock
    }

    pub fn clock_mut(&mut self) -> &mut WorldClock {
        &mut self.traffic.clock
    }

    /// Log lines of the simulation since the last call, and what went wrong in it.
    pub fn take_log(&mut self) -> Vec<String> {
        let mut lines = std::mem::take(&mut self.traffic.log);
        lines.extend(self.traffic.problems.drain(..).map(|p| format!("[Problem] {p}")));
        lines
    }

    /// Traffic events as reliable messages.
    fn drain_events(&mut self) -> Vec<Out> {
        for (_, d) in self.traffic.events.iter().filter(|e| e.0 == msg::TRAIN_SPAWN) {
            // a train that was coupled or split: its cars count anew, its driver's client reports them again
            let train_id = d.int("trainId") as u16;
            self.relay.released(train_id);
            self.uses.forget(train_id);
            self.motions.remove(&train_id); // its front may be another one now
        }
        let mut out: Vec<Out> = self.traffic.events.drain(..).map(|(t, d)| Out::reliable(t, d)).collect();
        out.extend(self.traffic.notices.drain(..).map(|(player, t, d)| Out::reliable_to(t, d, vec![player])));
        out
    }

    // -- player trains (M4) ----------------------------------------------------------------

    pub fn request_takeover(&mut self, player_id: u16, train_id: u16) -> (bool, String, Vec<Out>) {
        let (ok, reason) = self.traffic.take_over(train_id, player_id);
        let mut out = self.drain_events();
        if ok {
            self.uses.forget(train_id); // its driver's client reports them now
            out.push(Out::reliable(msg::TRAIN_CONTROL, Data::new().with("trainId", train_id).with("playerId", player_id)));
        }
        (ok, reason, out)
    }

    /// The console's `remove`.
    pub fn remove_train(&mut self, train_id: u16) -> (Result<String, String>, Vec<Out>) {
        let removed = self.traffic.remove_by_hand(train_id);
        (removed, self.drain_events())
    }

    pub fn hand_back(&mut self, player_id: Option<u16>, train_id: u16) -> (bool, Vec<Out>) {
        let ok = self.traffic.hand_back(train_id, player_id);
        if ok {
            self.uses.take_over_from(train_id, self.relay.outside(train_id));
            self.relay.released(train_id);
            self.motions.remove(&train_id);
        }
        let mut out = self.drain_events();
        if ok && self.traffic.trains.contains_key(&train_id) {
            out.push(Out::reliable(msg::TRAIN_CONTROL, Data::new().with("trainId", train_id).with("playerId", 0)));
            out.extend(self.uses.messages(train_id).into_iter().map(|d| Out::reliable(msg::TRAIN_USE, d)));
        }
        (ok, out)
    }

    /// PLAYER_COUPLING: a player's game has coupled the unit, or left one.
    pub fn player_coupling(&mut self, player_id: u16, d: &Data) -> Vec<Out> {
        let train_id = d.int("trainId") as u16;
        self.traffic.player_coupling(train_id, player_id, d.int("change"));
        self.drain_events()
    }

    /// Players who held up others or drove badly since the last call: (player, train, what). Trains to take
    /// back (Stalled, Lost) are still theirs: `hand_back`.
    pub fn take_offences(&mut self) -> Vec<(u16, u16, Offence)> {
        std::mem::take(&mut self.traffic.offences)
    }

    pub fn player_left(&mut self, player_id: u16) -> Vec<Out> {
        let ids: Vec<u16> = self.traffic.trains.values().filter(|t| t.driver == Some(player_id)).map(|t| t.id).collect();
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.hand_back(Some(player_id), id).1);
        }
        self.relay.player_left(player_id);
        out
    }

    /// The station's full name.
    pub fn station_name(&self, id: &str) -> String {
        self.traffic.map.stations.get(id).and_then(|s| s.name_full.clone()).unwrap_or_else(|| id.to_string())
    }

    /// PLAYER_TRAIN from a player: for the simulation, and passed on at once to the players
    /// near the train (TRAIN_MOTION). The time in it says when the train was there: the
    /// others work out where it is now, however long the report took.
    pub fn player_report(&mut self, player_id: u16, d: &Data, now: Instant) -> Vec<Out> {
        let train_id = d.int("trainId") as u16;
        if self.driver_of(train_id) != Some(player_id) {
            return Vec::new();
        }
        let now = self.server_ms(now);
        // the u32 in the report, nearest to now
        let late = (now - d.int("time")) & 0xFFFF_FFFF;
        let late = if late >= 0x8000_0000 { late - 0x1_0000_0000 } else { late };
        // from the future or too old: the client does not know the server's clock (yet)
        let time = if (0..=REPORT_LATE_MAX).contains(&late) { now - late } else { now };
        if self.motions.get(&train_id).is_some_and(|m| time < m.time) {
            return Vec::new(); // overtaken by a newer one
        }
        let (segment, distance, speed) = (d.int("segment"), d.num("distance"), d.num("speed").max(0.0));
        self.traffic.driver_sits(train_id, player_id, self.relay.driver_cab(train_id));
        self.traffic.player_report(train_id, player_id, segment, distance, speed, d.int("doors") != 0);
        if !self.traffic.is_near_route(train_id, segment, distance) {
            self.motions.remove(&train_id); // the others see it where the simulation has it
            return Vec::new();
        }
        let accel = if speed > 0.0 { d.num("accel").clamp(-5.0, 5.0) } else { 0.0 };
        self.motions.insert(train_id, Motion { time, segment, distance, speed, accel });
        let to = self.relay.watchers(train_id, player_id, 1);
        if to.is_empty() {
            return Vec::new();
        }
        let data = Data::new()
            .with("trainId", train_id)
            .with("time", time & 0xFFFF_FFFF)
            .with("segment", segment)
            .with("distance", distance)
            .with("speed", speed)
            .with("accel", accel);
        vec![Out { t: msg::TRAIN_MOTION, data, reliable: false, to: Some(to) }]
    }

    pub fn is_driving(&self, player_id: u16) -> bool {
        self.traffic.trains.values().any(|t| t.driver == Some(player_id))
    }

    fn driver_of(&self, train_id: u16) -> Option<u16> {
        self.traffic.trains.get(&train_id).and_then(|t| t.driver)
    }

    /// PLAYER_DOORS from a player (see `Relay::doors`).
    pub fn player_doors(&mut self, player_id: u16, d: &Data) -> Vec<Out> {
        let driver = self.driver_of(d.int("trainId") as u16);
        self.relay.doors(driver, player_id, d)
    }

    /// PLAYER_VEHICLE from a player (see `Relay::vehicle`).
    pub fn player_vehicle(&mut self, player_id: u16, d: &Data) -> Vec<Out> {
        let driver = self.driver_of(d.int("trainId") as u16);
        self.relay.vehicle(driver, player_id, d)
    }

    /// INTEREST from a player (see `Relay::interest`).
    pub fn player_interest(&mut self, player_id: u16, d: &Data) -> Vec<Out> {
        let trains = &self.traffic.trains;
        self.relay.interest(player_id, d, |id| trains.get(&id).and_then(|t| t.driver))
    }

    fn repeats(&mut self) -> Vec<Out> {
        let trains = &self.traffic.trains;
        self.uses.retain(|id| trains.contains_key(&id));
        self.uses.close_cab_doors(|id| trains.get(&id).is_some_and(|t| t.stands_open()));
        self.relay.repeats(|id| trains.get(&id).and_then(|t| t.driver))
    }

    // -- messages --------------------------------------------------------------------------

    pub fn clock_message(&self) -> Data {
        let c = self.clock();
        // the world clock moves with the ticks: it was this late at the last one
        let at = self.last.map_or(0, |t| self.server_ms(t));
        Data::new()
            .with("day", c.unix_day())
            .with("minute", c.minute_of_day())
            .with("timescale", c.timescale)
            .with("weather", self.weather)
            .with("serverTime", at & 0xFFFF_FFFF)
    }

    /// Change the weather for everyone (clients fade over to it).
    pub fn set_weather(&mut self, preset: u8) -> Vec<Out> {
        self.weather = preset;
        vec![Out::unreliable(msg::WORLD_CLOCK, self.clock_message())]
    }

    /// Everything a client that just joined needs: the clock and every train.
    pub fn welcome(&self) -> Vec<Out> {
        let mut out = vec![Out::unreliable(msg::WORLD_CLOCK, self.clock_message())];
        out.extend(self.traffic.cancelled_messages(0).into_iter().map(|d| Out::reliable(msg::RUNS_CANCELLED, d)));
        // before the trains: they run these trips
        out.extend(self.traffic.night_trip_messages().into_iter().map(|d| Out::reliable(msg::NIGHT_TRIPS, d)));
        for train in self.traffic.trains.values() {
            out.push(Out::reliable(msg::TRAIN_SPAWN, self.traffic.spawn_message(train)));
            // it stands at its stop, also without doors (parked); closing: it is about to leave
            if train.state == State::Dwell && train.doors != Doors::Closing {
                out.push(Out::reliable(msg::TRAIN_STOP, self.traffic.stop_message(train)));
            }
            for d in self.traffic.platform_messages(train) {
                out.push(Out::reliable(msg::TRAIN_PLATFORM, d));
            }
            if train.is_late() {
                out.push(Out::reliable(msg::TRAIN_DELAY, self.traffic.delay_message(train)));
            }
            if let Some(driver) = train.driver {
                out.push(Out::reliable(msg::TRAIN_CONTROL, Data::new().with("trainId", train.id).with("playerId", driver)));
            }
            out.extend(self.uses.messages(train.id).into_iter().map(|d| Out::reliable(msg::TRAIN_USE, d)));
            for e in &train.signal_routes {
                if e.odo > train.odo {
                    // signals still ahead of the train
                    out.push(Out::reliable(msg::ROUTE_SET, Traffic::route_message(train, e)));
                }
            }
        }
        out
    }

    // -- loop ------------------------------------------------------------------------------

    /// Call often; simulates at TICK intervals. Returns the messages to send, None if it
    /// did not tick. Everybody gets every train's position.
    pub fn update(&mut self, now: Instant) -> Option<Vec<Out>> {
        self.step(now, None)
    }

    /// The same, but these players get the positions of trains far from them less often.
    pub fn update_for(&mut self, now: Instant, players: &[Viewer]) -> Option<Vec<Out>> {
        self.step(now, Some(players))
    }

    fn step(&mut self, now: Instant, players: Option<&[Viewer]>) -> Option<Vec<Out>> {
        let Some(last) = self.last else {
            self.last = Some(now);
            return None;
        };
        let real = now.saturating_duration_since(last).as_secs_f64();
        if real < TICK {
            return None;
        }
        self.last = Some(now);
        let mut sim = self.traffic.clock.advance(real.min(1.0)); // a stalled server does not jump ahead
        while sim > 1e-9 {
            let dt = sim.min(MAX_SUBSTEP);
            self.traffic.update(dt);
            sim -= dt;
        }
        let mut out = self.drain_events();
        out.extend(self.states(now, real, players));
        if self.next_clock.is_none_or(|t| now >= t) {
            self.next_clock = Some(now + std::time::Duration::from_secs_f64(CLOCK_INTERVAL));
            out.push(Out::unreliable(msg::WORLD_CLOCK, self.clock_message()));
        }
        if self.next_doors.is_none_or(|t| now >= t) {
            self.next_doors = Some(now + std::time::Duration::from_secs_f64(DOORS_INTERVAL));
            out.extend(self.repeats());
        }
        Some(out)
    }

    /// The trains' positions, to each of `players` what it needs of them (None: all of them to
    /// everybody). `real`: seconds since the last ones.
    fn states(&mut self, now: Instant, real: f64, players: Option<&[Viewer]>) -> Vec<Out> {
        let now_ms = self.server_ms(now);
        let mut told = HashMap::new();
        let mut states: Vec<TrainState> = Vec::new();
        for (id, segment, distance, speed, rear_leads) in self.traffic.snapshot() {
            let before = self.told.get(&id).map_or(speed, |t| t.speed);
            // a player's train: where its driver last said it was, not where the simulation is
            let motion = self.motions.get(&id).filter(|m| now_ms - m.time <= REPORT_LATE_MAX).copied().unwrap_or(Motion {
                time: now_ms,
                segment,
                distance,
                speed,
                accel: if speed > 0.0 && self.driver_of(id).is_none() {
                    ((speed - before) / real).clamp(-ACCEL_MAX, ACCEL_MAX)
                } else {
                    0.0
                },
            });
            let now_told = Told::new(speed, motion.speed, rear_leads);
            let data = Data::new()
                .with("id", id)
                .with("segment", motion.segment)
                .with("distance", motion.distance)
                .with("speed", motion.speed)
                .with("rearLeads", rear_leads as i64)
                .with("accel", motion.accel)
                .with("age", (now_ms - motion.time).max(0));
            let at = self.traffic.map.position(motion.segment, motion.distance);
            states.push(TrainState { id, at, news: now_told.is_news(self.told.get(&id)), data });
            told.insert(id, now_told);
        }
        self.told = told;
        self.ticks += 1;
        let server_time = now_ms & 0xFFFF_FFFF;
        let messages = |entries: Vec<Data>, to: Option<Vec<u16>>| -> Vec<Out> {
            let message = |chunk: &[Data]| Out {
                t: msg::TRAIN_STATES,
                data: Data::new().with("serverTime", server_time).with("trains", Val::List(chunk.to_vec())),
                reliable: false,
                to: to.clone(),
            };
            entries.chunks(STATES_PER_MESSAGE).map(message).collect()
        };
        // in a world that runs faster, trains get too far within a second
        match players.filter(|_| self.traffic.clock.timescale <= 1.0) {
            Some(players) => players
                .iter()
                .flat_map(|&p| messages(states::for_viewer(&states, p, self.ticks, |id| self.relay.sees(p.id, id)), Some(vec![p.id])))
                .collect(),
            None => messages(states.into_iter().map(|s| s.data).collect(), None),
        }
    }

    pub fn status(&self) -> String {
        let t = &self.traffic;
        let moving = t.trains.values().filter(|tr| tr.speed > 0.1).count();
        format!(
            "World {} (x{}, {}): {} trains ({} moving), {} planned, {}",
            self.clock(),
            fmt_g(self.clock().timescale),
            weather_name(self.weather),
            t.trains.len(),
            moving,
            t.pending.len(),
            t.stats
        )
    }

    pub fn train_list(&self) -> String {
        let mut lines = Vec::new();
        for tr in self.traffic.trains.values() {
            let place = tr
                .leg
                .as_ref()
                .map(|l| format!("{}/{}", tr.stop_at(l.stop).station, l.platform))
                .unwrap_or_else(|| "-".into());
            lines.push(format!(
                "  {:5} {:32} {:8} {:5.1} km/h  next {:12} delay {:+.1} min  {}",
                tr.id,
                tr.describe(),
                format!("{:?}", tr.state).to_lowercase(),
                tr.speed * 3.6,
                place,
                tr.delay,
                tr.composition
            ));
        }
        if lines.is_empty() {
            "  (no trains)".into()
        } else {
            lines.join("\n")
        }
    }
}

/// A number as Python's {:g} writes it for the usual cases (1, 2.5, 60).
pub fn fmt_g(v: f64) -> String {
    let s = format!("{v}");
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}
