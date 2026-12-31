//! What player trains show others, passed on by the server: doors (PLAYER_DOORS ->
//! TRAIN_DOORS, v11) and lights, cabs and announcements (PLAYER_VEHICLE -> TRAIN_VEHICLE,
//! v12) by what each player sees (INTEREST). Only the driver of a train may send for it.
//!
//! Knows nothing of the traffic: the world passes who drives a train.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use mp_proto::{msg, Data, Val};

use super::traffic::DriverCab;
use super::Out;
use crate::moderation::Bucket;

pub const VEHICLE_CHUNK_BYTES: usize = 900; // entries per TRAIN_VEHICLE at most this big
/// Values kept per train at most, as `VehicleState::size` counts them: about 10,000, many times
/// what a train has.
const VEHICLE_STATE_BYTES: usize = 1024 * 1024;
/// What a driver may have passed on at once, as (per second, at once). The mod looks at the doors
/// ten times a second, and they rarely change more than a few times in a row. What is too much
/// isn't lost: the others get the newest state a little later (`repeats`).
const LIMIT_DOORS: (f64, f64) = (5.0, 50.0);
/// Bytes of lights, cabs and announcements: a train in use needs a few thousand a second, all of
/// one at once some ten thousand.
const LIMIT_VEHICLE: (f64, f64) = (30_000.0, 500_000.0);
/// what a message counts besides its entries
const VEHICLE_MESSAGE_BYTES: usize = 100;
/// Cars in a door report at most: far more than a train has.
const MAX_CARS: usize = 32;

/// The driver's last value of something on its train (PLAYER_VEHICLE, levels 1 and 2).
#[derive(Clone, Debug, PartialEq)]
struct VehicleValue {
    level: u8,
    num: f64,
    text: String,
}

/// The driver's last values of a train by (car, key). The keys are what the client sends: only
/// so much is kept.
#[derive(Default)]
struct VehicleState {
    values: BTreeMap<(u8, String), VehicleValue>,
    /// sum of `size`
    bytes: usize,
    /// changes held back (LIMIT_VEHICLE): whoever sees the train gets the value as it is then
    waiting: BTreeSet<(u8, String)>,
}

impl VehicleState {
    /// About what a value takes up.
    fn size(key: &str, value: &VehicleValue) -> usize {
        64 + key.len() + value.text.len()
    }

    /// Beyond VEHICLE_STATE_BYTES a value is not kept.
    fn insert(&mut self, car: u8, key: &str, value: VehicleValue) {
        let id = (car, key.to_string());
        let old = self.values.get(&id).map_or(0, |v| Self::size(key, v));
        let bytes = self.bytes - old + Self::size(key, &value);
        if bytes <= VEHICLE_STATE_BYTES {
            self.bytes = bytes;
            self.values.insert(id, value);
        }
    }
}

/// What a player may still have passed on.
struct Budget {
    doors: Bucket,
    vehicle: Bucket,
}

impl Default for Budget {
    fn default() -> Self {
        Self { doors: Bucket::new(LIMIT_DOORS.0, LIMIT_DOORS.1), vehicle: Bucket::new(LIMIT_VEHICLE.0, LIMIT_VEHICLE.1) }
    }
}

#[derive(Default)]
pub struct Relay {
    /// The last door state each player's train reported (TRAIN_DOORS), repeated for lost
    /// packets and players who join later
    doors: HashMap<u16, Data>,
    /// trains whose door state was passed on since the last repeats: everybody has it
    passed_on: HashSet<u16>,
    /// Per player train: the driver's last values (levels 1 and 2), sent to players when they
    /// come close enough to see them
    vehicle: HashMap<u16, VehicleState>,
    /// Per player: train -> how much of it they see (INTEREST: 1 outside, 2 cabs)
    interest: HashMap<u16, HashMap<u16, u8>>,
    /// per player who drives
    budgets: HashMap<u16, Budget>,
}

/// The level a player must see of a train to get entries of `level` (3: events, as 1).
fn needed_level(level: u8) -> u8 {
    if level >= 3 {
        1
    } else {
        level
    }
}

/// What an entry takes up in a message.
fn entry_size(e: &Data) -> usize {
    1 + e.str("key").len() + 1 + 4 + e.str("text").len() + 1
}

/// TRAIN_VEHICLE messages for these entries, each at most VEHICLE_CHUNK_BYTES.
fn vehicle_messages(train_id: u16, level: u8, entries: Vec<Data>) -> Vec<Data> {
    let mut out = Vec::new();
    let mut current: Vec<Data> = Vec::new();
    let mut size = 0;
    for e in entries {
        let s = entry_size(&e);
        if !current.is_empty() && (size + s > VEHICLE_CHUNK_BYTES || current.len() >= 255) {
            out.push(std::mem::take(&mut current));
            size = 0;
        }
        current.push(e);
        size += s;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out.into_iter()
        .map(|entries| Data::new().with("trainId", train_id).with("level", level).with("entries", Val::List(entries)))
        .collect()
}

/// At most `max` bytes of `text`, cut at a character boundary.
fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

impl Relay {
    /// The players (without the driver) who see at least `level` of a train.
    pub fn watchers(&self, train_id: u16, driver: u16, level: u8) -> Vec<u16> {
        let mut to: Vec<u16> = self
            .interest
            .iter()
            .filter(|(p, seen)| **p != driver && seen.get(&train_id).copied().unwrap_or(0) >= level)
            .map(|(p, _)| *p)
            .collect();
        to.sort();
        to
    }

    /// Does this player's game show a train another player drives (INTEREST)?
    pub fn sees(&self, player_id: u16, train_id: u16) -> bool {
        self.interest.get(&player_id).is_some_and(|seen| seen.contains_key(&train_id))
    }

    /// PLAYER_DOORS from `player_id` (`driver`: who drives that train): passed on to
    /// everyone as TRAIN_DOORS, reliably when a door changed. Older states (by `seq`) and
    /// reports from anyone else are dropped. Too many (LIMIT_DOORS) are only kept, `repeats`
    /// passes the last one on.
    pub fn doors(&mut self, driver: Option<u16>, player_id: u16, d: &Data) -> Vec<Out> {
        let train_id = d.int("trainId") as u16;
        if driver != Some(player_id) || d.list("cars").len() > MAX_CARS {
            return Vec::new();
        }
        let seq = d.int("seq") as u16;
        let mut changed = true;
        if let Some(old) = self.doors.get(&train_id) {
            changed = old.list("cars") != d.list("cars");
            let delta = seq.wrapping_sub(old.int("seq") as u16);
            if delta == 0 || delta >= 0x8000 {
                return Vec::new(); // the same or an older state (reordered)
            }
        }
        let msg = Data::new()
            .with("trainId", train_id)
            .with("seq", seq)
            .with("segment", d.int("segment"))
            .with("distance", d.num("distance"))
            .with("cars", Val::List(d.list("cars").to_vec()));
        self.doors.insert(train_id, msg.clone());
        if !self.budgets.entry(player_id).or_default().doors.take() {
            return Vec::new();
        }
        self.passed_on.insert(train_id);
        vec![Out { t: msg::TRAIN_DOORS, data: msg, reliable: changed, to: None }]
    }

    /// Whether the driver has a side of a car unlocked (side 1 left, 2 right, as in TRAIN_DOORS).
    pub fn is_unlocked(&self, train_id: u16, car: i64, side: i64) -> bool {
        let cars = self.doors.get(&train_id).map_or(&[][..], |d| d.list("cars"));
        usize::try_from(car - 1).ok().and_then(|i| cars.get(i)).is_some_and(|c| c.int("unlocked") & side != 0)
    }

    /// Where the driver sits (MP_Vehicle.lua: "cab" of car 1), None: their game hasn't said yet.
    pub fn driver_cab(&self, train_id: u16) -> Option<DriverCab> {
        let cab = self.vehicle.get(&train_id)?.values.get(&(1, "cab".to_string()))?;
        // "<car>:k<end><n>", the end F: where the cars are counted from, as in PLAYER_DOORS
        let faces_first = match cab.text.split_once(":k").and_then(|(_, end)| end.chars().next()) {
            Some('F') => Some(true),
            Some('R') => Some(false),
            _ => None,
        };
        Some(DriverCab { by_ai: cab.num == 2.0, faces_first, first_end: self.doors.get(&train_id).map(|d| d.int("segment")) })
    }

    /// The driver's last values of the outside of a train: car, key, number.
    pub fn outside(&self, train_id: u16) -> impl Iterator<Item = (u8, &str, f64)> {
        let values = self.vehicle.get(&train_id).into_iter().flat_map(|s| &s.values);
        values.filter(|(_, v)| v.level == 1).map(|((car, key), v)| (*car, key.as_str(), v.num))
    }

    /// PLAYER_VEHICLE from `player_id`: levels 1 and 2 are kept; passed on as TRAIN_VEHICLE
    /// to the players who see that much of the train (events: who sees it at all). Beyond
    /// LIMIT_VEHICLE, `repeats` passes the kept values on later; events are left out.
    pub fn vehicle(&mut self, driver: Option<u16>, player_id: u16, d: &Data) -> Vec<Out> {
        let train_id = d.int("trainId") as u16;
        if driver != Some(player_id) {
            return Vec::new();
        }
        let level = d.int("level");
        if !(1..=3).contains(&level) {
            return Vec::new();
        }
        let level = level as u8;
        let entries: Vec<Data> = d
            .list("entries")
            .iter()
            .map(|e| {
                Data::new()
                    .with("car", e.int("car").clamp(0, 255))
                    .with("key", crate::server::sanitize(e.str("key"), 200))
                    .with("num", e.num("num"))
                    .with("text", truncate(e.str("text"), 1000))
            })
            .collect();
        if level <= 2 {
            let state = self.vehicle.entry(train_id).or_default();
            for e in &entries {
                let value = VehicleValue { level, num: e.num("num"), text: e.str("text").to_string() };
                state.insert(e.int("car") as u8, e.str("key"), value);
            }
        }
        let to = self.watchers(train_id, player_id, needed_level(level));
        if to.is_empty() {
            return Vec::new();
        }
        let bytes = VEHICLE_MESSAGE_BYTES + entries.iter().map(entry_size).sum::<usize>();
        let allowed = self.budgets.entry(player_id).or_default().vehicle.take_many(bytes as f64);
        if let Some(state) = self.vehicle.get_mut(&train_id).filter(|_| level <= 2) {
            for e in &entries {
                let id = (e.int("car") as u8, e.str("key").to_string());
                if allowed {
                    state.waiting.remove(&id);
                } else if state.values.contains_key(&id) {
                    state.waiting.insert(id);
                }
            }
        }
        if !allowed {
            return Vec::new();
        }
        vehicle_messages(train_id, level, entries)
            .into_iter()
            .map(|data| Out::reliable_to(msg::TRAIN_VEHICLE, data, to.clone()))
            .collect()
    }

    /// INTEREST from `player_id`: how much it sees of the trains other players drive
    /// (`driver_of`). Where it sees more than before, it gets the newly seen levels.
    pub fn interest(&mut self, player_id: u16, d: &Data, driver_of: impl Fn(u16) -> Option<u16>) -> Vec<Out> {
        let mut seen: HashMap<u16, u8> = HashMap::new();
        for t in d.list("trains") {
            let level = t.int("level").clamp(0, 2) as u8;
            if level > 0 {
                seen.insert(t.int("id") as u16, level);
            }
        }
        let before = self.interest.remove(&player_id).unwrap_or_default();
        let mut ids: Vec<u16> = seen.keys().copied().collect();
        ids.sort();
        let mut out = Vec::new();
        for id in ids {
            let (from, to) = (before.get(&id).copied().unwrap_or(0), seen[&id]);
            let driven_by_other = driver_of(id).is_some_and(|p| p != player_id);
            let Some(state) = self.vehicle.get(&id).filter(|_| driven_by_other) else { continue };
            for level in (from + 1)..=to {
                let entries: Vec<Data> = state
                    .values
                    .iter()
                    .filter(|(_, v)| v.level == level)
                    .map(|((car, key), v)| {
                        Data::new().with("car", *car).with("key", key.as_str()).with("num", v.num).with("text", v.text.as_str())
                    })
                    .collect();
                for data in vehicle_messages(id, level, entries) {
                    out.push(Out::reliable_to(msg::TRAIN_VEHICLE, data, vec![player_id]));
                }
            }
        }
        self.interest.insert(player_id, seen);
        out
    }

    /// A train no player drives any more: its doors and values are forgotten.
    pub fn released(&mut self, train_id: u16) {
        self.doors.remove(&train_id);
        self.vehicle.remove(&train_id);
    }

    pub fn player_left(&mut self, player_id: u16) {
        self.interest.remove(&player_id);
        self.budgets.remove(&player_id);
    }

    /// Once a second: door states again, and what was held back. `driver_of`: who drives a train.
    pub fn repeats(&mut self, driver_of: impl Fn(u16) -> Option<u16>) -> Vec<Out> {
        let mut out = self.door_repeats(|id| driver_of(id).is_some());
        let mut ids: Vec<u16> = self.vehicle.iter().filter(|(_, s)| !s.waiting.is_empty()).map(|(id, _)| *id).collect();
        ids.sort();
        for id in ids {
            if let Some(driver) = driver_of(id) {
                out.extend(self.held_back(id, driver));
            }
        }
        out
    }

    /// The values of a train that were held back, as many as may be passed on now.
    fn held_back(&mut self, train_id: u16, driver: u16) -> Vec<Out> {
        let budget = &mut self.budgets.entry(driver).or_default().vehicle;
        let Some(state) = self.vehicle.get_mut(&train_id) else { return Vec::new() };
        let mut by_level: [Vec<Data>; 2] = Default::default();
        while let Some((car, key)) = state.waiting.first().cloned() {
            if let Some(v) = state.values.get(&(car, key.clone())) {
                let e = Data::new().with("car", car).with("key", key.as_str()).with("num", v.num).with("text", v.text.as_str());
                if !budget.take_many(entry_size(&e) as f64) {
                    break;
                }
                by_level[usize::from(v.level == 2)].push(e);
            }
            state.waiting.pop_first();
        }
        let mut out = Vec::new();
        for (level, entries) in (1u8..).zip(by_level) {
            let to = self.watchers(train_id, driver, level);
            if !to.is_empty() {
                out.extend(vehicle_messages(train_id, level, entries).into_iter().map(|d| Out::reliable_to(msg::TRAIN_VEHICLE, d, to.clone())));
            }
        }
        out
    }

    /// The door states of the players' trains again, where the driver didn't do so itself since
    /// the last call: its game sends them once a second, and stands still at times. (Forgets
    /// trains no player drives.)
    fn door_repeats(&mut self, driven: impl Fn(u16) -> bool) -> Vec<Out> {
        self.doors.retain(|id, _| driven(*id));
        self.vehicle.retain(|id, _| driven(*id));
        let passed_on = std::mem::take(&mut self.passed_on);
        let mut ids: Vec<u16> = self.doors.keys().copied().filter(|id| !passed_on.contains(id)).collect();
        ids.sort();
        ids.into_iter().map(|id| Out::unreliable(msg::TRAIN_DOORS, self.doors[&id].clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doors(seq: i64, right: i64) -> Data {
        Data::new().with("trainId", 7).with("seq", seq).with("segment", 1).with("distance", 460.0).with(
            "cars",
            Val::List(vec![Data::new().with("unlocked", 2).with("left", 0).with("right", right)]),
        )
    }

    fn entry(car: i64, key: &str, num: f64) -> Data {
        Data::new().with("car", car).with("key", key).with("num", num).with("text", "")
    }

    fn vehicle(level: i64, entries: Vec<Data>) -> Data {
        Data::new().with("trainId", 7).with("level", level).with("entries", Val::List(entries))
    }

    fn interest(levels: &[(i64, i64)]) -> Data {
        Data::new().with(
            "trains",
            Val::List(levels.iter().map(|&(id, l)| Data::new().with("id", id).with("level", l)).collect()),
        )
    }

    fn targets(out: &[Out]) -> Vec<Option<Vec<u16>>> {
        out.iter().map(|o| o.to.clone()).collect()
    }

    fn keys(out: &[Out]) -> Vec<String> {
        out.iter().flat_map(|o| o.data.list("entries").iter().map(|e| e.str("key").to_string()).collect::<Vec<_>>()).collect()
    }

    #[test]
    fn door_relay() {
        let mut r = Relay::default();
        let out = r.doors(Some(5), 5, &doors(3, 5));
        assert_eq!(out.len(), 1);
        assert!(out[0].to.is_none() && out[0].reliable && out[0].t == msg::TRAIN_DOORS, "a change: to everyone, reliable");
        assert_eq!(out[0].data.list("cars")[0].int("right"), 5);
        let again = r.doors(Some(5), 5, &doors(4, 5));
        assert!(again.len() == 1 && !again[0].reliable, "the same doors again: unreliable");
        assert!(r.doors(Some(5), 5, &doors(5, 7))[0].reliable, "another change");
        assert!(r.doors(Some(5), 6, &doors(6, 1)).is_empty(), "someone else's report for that train is dropped");
        assert!(r.doors(Some(5), 5, &doors(2, 1)).is_empty(), "an older one is dropped");
        assert!(r.doors(Some(5), 5, &doors(5, 1)).is_empty(), "the same one is dropped");
        assert!(r.doors(None, 5, &doors(9, 1)).is_empty(), "a train nobody drives: dropped");
        let mut wrap = Relay::default();
        wrap.doors(Some(5), 5, &doors(65535, 1));
        assert_eq!(wrap.doors(Some(5), 5, &doors(0, 2)).len(), 1, "sequence numbers wrap");
        assert!(r.door_repeats(|_| true).is_empty(), "just passed on: not twice");
        assert_eq!(r.door_repeats(|_| true).len(), 1, "nothing more from the driver: repeated while driven");
        r.doors(Some(5), 5, &doors(6, 7));
        assert!(r.door_repeats(|_| true).is_empty() && r.door_repeats(|_| true).len() == 1, "again after its next report");
        assert!(r.door_repeats(|_| false).is_empty() && r.door_repeats(|_| true).is_empty(), "handed back: no more repeats");
    }

    #[test]
    fn vehicle_relay_by_interest() {
        let mut r = Relay::default();
        let driver = |_| Some(5);
        // nobody sees the train: kept, not sent
        assert!(r.vehicle(Some(5), 5, &vehicle(1, vec![entry(1, "hF1", 3.0)])).is_empty());
        assert!(r.vehicle(Some(5), 5, &vehicle(2, vec![entry(1, "kF1:i:reverser", 2.0)])).is_empty());
        assert!(r.vehicle(Some(5), 6, &vehicle(1, vec![entry(1, "hF1", 9.0)])).is_empty(), "only the driver");
        assert!(r.vehicle(Some(5), 5, &vehicle(4, vec![entry(1, "x", 1.0)])).is_empty(), "unknown level");

        // player 9 comes near: the outside as it is now, no cabs
        let out = r.interest(9, &interest(&[(7, 1)]), driver);
        assert_eq!(keys(&out), vec!["hF1"]);
        assert_eq!(out[0].data.int("level"), 1);
        assert_eq!(targets(&out), vec![Some(vec![9])]);
        assert!(out[0].reliable && out[0].t == msg::TRAIN_VEHICLE);
        // closer: the cabs
        let out = r.interest(9, &interest(&[(7, 2)]), driver);
        assert_eq!(keys(&out), vec!["kF1:i:reverser"], "only the newly seen level");
        assert!(r.interest(9, &interest(&[(7, 2)]), driver).is_empty(), "the same interest: nothing again");

        // player 11 sees the outside, the driver itself says it sees everything
        r.interest(11, &interest(&[(7, 1)]), driver);
        r.interest(5, &interest(&[(7, 2)]), driver);
        let out = r.vehicle(Some(5), 5, &vehicle(2, vec![entry(1, "kF1:i:reverser", 3.0)]));
        assert_eq!(targets(&out), vec![Some(vec![9])], "cab entries only to who sees the cabs, not to the driver");
        let out = r.vehicle(Some(5), 5, &vehicle(1, vec![entry(1, "hF1", 2.0)]));
        assert_eq!(targets(&out), vec![Some(vec![9, 11])], "outside to everyone near");
        let out = r.vehicle(Some(5), 5, &vehicle(3, vec![Data::new().with("car", 1).with("key", "ann").with("num", 0).with("text", "/A|/B")]));
        assert_eq!(targets(&out), vec![Some(vec![9, 11])], "events to everyone who sees the train");

        // 11 comes closer: the cabs as they are now; events were not kept
        let out = r.interest(11, &interest(&[(7, 2)]), driver);
        assert_eq!(keys(&out), vec!["kF1:i:reverser"]);
        assert_eq!(out[0].data.list("entries")[0].num("num"), 3.0);
        // 9 goes away and back: everything again
        r.interest(9, &interest(&[]), driver);
        let out = r.interest(9, &interest(&[(7, 2)]), driver);
        assert_eq!(keys(&out), vec!["hF1", "kF1:i:reverser"]);
        assert_eq!(out[0].data.list("entries")[0].num("num"), 2.0, "the newest value");

        // a train the player drives itself, or nobody: no snapshot
        let mut own = Relay::default();
        own.vehicle(Some(9), 9, &vehicle(1, vec![entry(1, "hF1", 3.0)]));
        assert!(own.interest(9, &interest(&[(7, 1)]), |_| Some(9)).is_empty());
        assert!(own.interest(10, &interest(&[(7, 1)]), |_| None).is_empty());

        // hand-back and leaving
        r.released(7);
        assert!(r.interest(12, &interest(&[(7, 2)]), driver).is_empty(), "handed back: values forgotten");
        r.player_left(9);
        let out = r.vehicle(Some(5), 5, &vehicle(1, vec![entry(1, "hF1", 1.0)]));
        assert_eq!(targets(&out), vec![Some(vec![11, 12])], "a player who left gets nothing");
    }

    #[test]
    fn too_many_door_changes_wait() {
        let mut r = Relay::default();
        let sent = (0..500).filter(|i| !r.doors(Some(5), 5, &doors(i + 1, i % 9)).is_empty()).count();
        assert!((50..60).contains(&sent), "{sent}");
        r.repeats(|_| Some(5)); // passed on in the last second
        let out = r.repeats(|_| Some(5));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data.list("cars")[0].int("right"), 499 % 9, "the newest state gets there");
        // another driver has a budget of their own, and a player who comes back a new one
        let other = |seq| doors(seq, 3).with("trainId", 8);
        assert!(!r.doors(Some(6), 6, &other(1)).is_empty());
        // no train is that long
        let long = Data::new().with("trainId", 9).with("seq", 1).with("cars", Val::List(vec![Data::new(); MAX_CARS + 1]));
        assert!(r.doors(Some(6), 6, &long).is_empty() && !r.doors.contains_key(&9));
    }

    #[test]
    fn too_many_vehicle_changes_wait() {
        let mut r = Relay::default();
        let driver = |_: u16| Some(5);
        r.interest(9, &interest(&[(7, 1)]), driver);
        r.interest(10, &interest(&[(7, 2)]), driver);
        let text = "x".repeat(1000);
        let big = |n: usize| {
            let e = |level: usize| Data::new().with("car", 1).with("key", format!("k{level}")).with("num", n).with("text", text.as_str());
            [vehicle(1, vec![e(1)]), vehicle(2, vec![e(2)])]
        };
        let sent = (0..2000).flat_map(big).filter(|d| !r.vehicle(Some(5), 5, d).is_empty()).count();
        assert!((400..600).contains(&sent), "{sent} of 4000");
        assert_eq!(r.vehicle[&7].waiting.len(), 2);
        // as soon as there is room again: the newest values, each to who sees them, once
        r.budgets.clear();
        let out = r.repeats(driver);
        let got: Vec<_> = out.iter().map(|o| (o.to.clone().unwrap(), o.data.int("level"), o.data.list("entries")[0].num("num"))).collect();
        assert_eq!(got, vec![(vec![9, 10], 1, 1999.0), (vec![10], 2, 1999.0)]);
        assert!(r.repeats(driver).is_empty());
        // nobody near: nothing counts
        let mut r = Relay::default();
        (0..2000).flat_map(big).for_each(|d| assert!(r.vehicle(Some(5), 5, &d).is_empty()));
        assert!(r.budgets.is_empty() && r.vehicle[&7].waiting.is_empty());
    }

    #[test]
    fn a_busy_driver_stays_below_the_limits() {
        // ten minutes: doors of eight cars changing twice a second, 60 values four times a second
        let (mut doors, mut vehicle) = (Bucket::new(LIMIT_DOORS.0, LIMIT_DOORS.1), Bucket::new(LIMIT_VEHICLE.0, LIMIT_VEHICLE.1));
        let start = std::time::Instant::now();
        assert!(vehicle.take_many_at(200_000.0, start), "all of a train at once");
        for i in 0..2400 {
            let now = start + std::time::Duration::from_millis(250 * i);
            assert!(i % 2 == 1 || doors.take_many_at(1.0, now));
            assert!(vehicle.take_many_at((VEHICLE_MESSAGE_BYTES + 60 * 40) as f64, now));
        }
    }

    #[test]
    fn a_driver_can_not_fill_the_memory() {
        let mut r = Relay::default();
        let text = "x".repeat(1000);
        let long = |i: usize| vehicle(1, vec![Data::new().with("car", 1).with("key", format!("key{i}")).with("num", 1).with("text", text.as_str())]);
        for i in 0..5000 {
            r.vehicle(Some(5), 5, &long(i));
        }
        let state = &r.vehicle[&7];
        assert!((900..1000).contains(&state.values.len()), "{}", state.values.len());
        assert!(state.bytes <= VEHICLE_STATE_BYTES);
        // values that are there still change, also when it is full, and the sum stays right
        r.vehicle(Some(5), 5, &vehicle(1, vec![entry(1, "key0", 3.0)]));
        let state = &r.vehicle[&7];
        assert_eq!(state.values[&(1, "key0".to_string())].num, 3.0);
        assert_eq!(state.bytes, state.values.iter().map(|((_, key), v)| VehicleState::size(key, v)).sum::<usize>());
        // far more than a real train has: all kept
        let mut r = Relay::default();
        for car in 1..=8 {
            r.vehicle(Some(5), 5, &vehicle(2, (0..1000).map(|i| entry(car, &format!("kF1:i:interactable{i}"), 1.0)).collect()));
        }
        assert_eq!(r.vehicle[&7].values.len(), 8000);
    }

    #[test]
    fn vehicle_chunks() {
        let entries: Vec<Data> = (0..600).map(|i| entry(1, &format!("k1:i:switch{i}"), 1.0)).collect();
        let messages = vehicle_messages(7, 2, entries);
        assert!(messages.len() > 1);
        let mut total = 0;
        for m in &messages {
            let encoded = mp_proto::encode(msg::TRAIN_VEHICLE, m, Some(1)).unwrap();
            assert!(encoded.len() < 1100, "{} bytes", encoded.len());
            total += m.list("entries").len();
        }
        assert_eq!(total, 600);
        assert_eq!(needed_level(3), 1);
        assert_eq!(truncate("äöü", 3), "ä");
        let mut r = Relay::default();
        let long = "x".repeat(3000);
        r.interest(9, &interest(&[(7, 1)]), |_| Some(5));
        let out = r.vehicle(
            Some(5),
            5,
            &vehicle(1, vec![Data::new().with("car", 1).with("key", "pis\u{1}").with("num", 1).with("text", long.as_str())]),
        );
        let e = &out[0].data.list("entries")[0];
        assert_eq!(e.str("text").len(), 1000, "long texts cut");
        assert_eq!(e.str("key"), "pis ", "control characters in keys replaced");
    }
}
