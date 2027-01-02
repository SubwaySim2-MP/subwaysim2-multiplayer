//! Trains that couple a unit or leave one at a stop where they change ends, in a siding
//! (`coupleStanding`, `uncoupleFrontUnits`: UBahnSimBerlin_Gesamt, USB_TrainCoupling.lua).
//!
//! The train comes in, and what happens is at its front: the unit standing there is coupled, or
//! the first units stay there. Then it leaves the other way, so for the server the train gets
//! longer or shorter at its tail once it has turned. All units keep their numbers.
//!
//! The units that wait in the siding or stay there are trains of their own (standing.rs). Without one
//! in the siding the train stays as it is, as in singleplayer. Players couple and split in their own
//! game (TRAIN_COUPLING says what, PLAYER_COUPLING that it is done). If they don't, the server
//! does it after the time a player's train may stand (`idle_takeover`).

use mp_proto::{msg, Data};

use super::authority::conflicts;
use super::cars::CarDraw;
use super::standing::NewUnit;
use super::train::{State, StopKey, Train};
use super::{Traffic, IDLE_TAKEOVER, PLAYER_STOP_TOLERANCE};
use crate::world::routing::Piece;

const LOOK_BEHIND: f64 = 60.0; // m of track kept in mind beyond the front of a train that couples

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Couple = 1,
    Split = 2,
}

/// What a player's train is to do at a stop ahead.
#[derive(Debug, Clone)]
pub(super) struct Planned {
    key: StopKey,
    change: Change,
    /// the unit to couple, once it stands there
    unit: Option<u16>,
    /// the player's game has done it: it counts as soon as the train stands
    done: bool,
}

/// A unit of a train: its type and what was drawn for it.
type Part = (String, Vec<CarDraw>);

/// The draws of a composition per unit (`draw_list`: "pick" comes before its "unit", cars after it).
fn by_unit(cars: &[CarDraw]) -> Vec<Vec<CarDraw>> {
    let mut out: Vec<Vec<CarDraw>> = Vec::new();
    let mut picked = false;
    for car in cars {
        let starts = car.key == "pick" || car.key == "unit" && !picked;
        picked = car.key == "pick";
        match out.last_mut() {
            Some(last) if !starts => last.push(car.clone()),
            _ => out.push(vec![car.clone()]),
        }
    }
    out
}

pub(super) fn cars_text(cars: &[CarDraw]) -> String {
    cars.iter().map(|c| format!("{}={}", c.key, c.value)).collect::<Vec<_>>().join("\n")
}

impl Traffic {
    /// What happens to the train at a stop of its chain, by the length it has now.
    pub(super) fn change_at(train: &Train, key: StopKey) -> Option<Change> {
        if train.formed_at == Some(key) {
            return None;
        }
        let stop = train.stop_at(key);
        if stop.couple_standing && stop.coupling_max_length.is_none_or(|max| train.length <= max) {
            Some(Change::Couple)
        } else if stop.uncouple_front_units > 0 && stop.uncoupling_min_length.is_none_or(|min| train.length > min) {
            Some(Change::Split)
        } else {
            None
        }
    }

    /// The changes ahead on the train's trip and the next one, from the stop it is at or runs to.
    pub(super) fn changes(train: &Train) -> impl Iterator<Item = (StopKey, Change)> + '_ {
        let here = (train.trip_index, train.stop_index);
        let stops = (here.0..train.chain.len().min(here.0 + 2)).flat_map(|trip| (0..train.chain[trip].real.len()).map(move |real| StopKey { trip, real }));
        stops.filter(move |k| (k.trip, k.real) >= here).filter_map(|k| Some((k, Self::change_at(train, k)?)))
    }

    /// The units of a train from its front to its tail; None: not known.
    fn parts(&self, train: &Train) -> Option<Vec<Part>> {
        let vehicles = &self.data.compositions.get(&train.base_composition)?.vehicles;
        let cars = if train.cars.is_empty() { vec![vec![]; vehicles.len()] } else { by_unit(&train.cars) };
        if vehicles.is_empty() || cars.len() != vehicles.len() {
            return None;
        }
        let mut parts: Vec<Part> = vehicles.iter().cloned().zip(cars).collect();
        if train.list_turned {
            parts.reverse();
        }
        Some(parts)
    }

    /// The composition of exactly these units, in this order.
    fn composition_of<'a>(&self, vehicles: impl Iterator<Item = &'a String>) -> Option<String> {
        let vehicles: Vec<&String> = vehicles.collect();
        let same = self.data.compositions.iter().filter(|(_, c)| c.vehicles.iter().eq(vehicles.iter().copied()));
        same.map(|(name, _)| name).min_by_key(|name| (name.len(), name.as_str())).cloned()
    }

    /// The composition and cars of a train as a client has to list them that makes it now: it puts
    /// the first unit at the end that leads (MP_Puppets.create).
    pub(super) fn listed(&self, train: &Train) -> (String, String, Vec<CarDraw>) {
        let as_is = || (train.composition.clone(), train.base_composition.clone(), train.cars.clone());
        let driver_at_tail = train.cab_rear_leads != train.rear_leads;
        if train.list_turned == driver_at_tail {
            return as_is();
        }
        let Some(mut parts) = self.parts(train) else { return as_is() };
        if driver_at_tail {
            parts.reverse();
        }
        let Some(base) = self.composition_of(parts.iter().map(|p| &p.0)) else { return as_is() };
        let same = self.data.compositions.get(&train.base_composition).map(|c| &c.vehicles) == self.data.compositions.get(&base).map(|c| &c.vehicles);
        let (composition, base) = match (same, train.composition == train.base_composition) {
            (true, _) => (train.composition.clone(), train.base_composition.clone()),
            (false, true) => (base.clone(), base),
            (false, false) => return as_is(), // a repaint is only there in its own order
        };
        (composition, base, parts.into_iter().flat_map(|p| p.1).collect())
    }

    /// Does the train at this stop still have to couple or leave a unit there?
    pub(super) fn is_to_change(&self, train: &Train) -> bool {
        if train.state != State::Dwell || train.stop_index >= train.n_real() {
            return false;
        }
        let key = train.stop_key();
        match Self::change_at(train, key) {
            Some(Change::Couple) => self.unit_for(train, key).is_some(),
            change => change.is_some(),
        }
    }

    /// The track ahead of a train that is to couple here, for when it has turned: its tail will
    /// stand there.
    pub(super) fn room_to_couple(&self, train: &Train) -> f64 {
        if self.is_to_change(train) { LOOK_BEHIND } else { 0.0 }
    }

    /// The train has turned at its stop: it gets its new length.
    pub(super) fn change_formation(&mut self, train: &mut Train) {
        if train.state != State::Dwell || train.stop_index >= train.n_real() || train.turn_pending || train.rear_leads == train.arrived_leads {
            return;
        }
        let key = train.stop_key();
        let Some(change) = Self::change_at(train, key) else { return };
        train.planned.take_if(|p| p.key == key);
        train.formed_at = Some(key);
        let old = train.composition.clone();
        match self.form(train, key, change) {
            Ok(()) => {
                self.stats.formed[change as usize - 1] += 1;
                self.log.push(format!("{}: train {} ({}) {}: {} -> {}", self.clock, train.id, train.describe(), does(change), old, train.composition));
                if train.next_leg.is_some() || !train.ahead.is_empty() {
                    self.drop_ahead(train, 0.0); // planned for the old length
                }
                if train.driver.is_some() {
                    if change == Change::Split {
                        train.cab_rear_leads = train.rear_leads; // the game puts its driver into the other cab
                    }
                    if train.player.turning.is_some() {
                        train.player.turning = Some(0.0); // all of the time for the walk to the other cab
                    }
                    self.tell_formation(train);
                }
            }
            Err(why) => {
                self.stats.not_formed += 1;
                self.problems.push(format!("{}: train {} ({}) can't be changed, {}: {why}", self.clock, train.id, train.describe(), does(change)));
            }
        }
    }

    fn form(&mut self, train: &mut Train, key: StopKey, change: Change) -> Result<(), String> {
        let mut parts = self.parts(train).ok_or("its units are not known")?;
        let old_rear = self.rear_of(train, train.length).ok_or("the track under it is not known")?;
        let mut unit = None;
        let mut left = vec![];
        match change {
            Change::Split => {
                let stay = train.stop().map_or(0, |s| s.uncouple_front_units);
                if stay >= parts.len() {
                    return Err("it has too few units".into());
                }
                left = parts.split_off(parts.len() - stay);
                left.reverse(); // from its front as the train came in
            }
            Change::Couple => {
                let id = self.unit_for(train, key).ok_or("no unit stands there")?;
                parts.extend(self.parts(&self.trains[&id]).ok_or("the units there are not known")?.into_iter().rev());
                unit = Some(id);
            }
        }
        let name = self.composition_of(parts.iter().map(|p| &p.0)).ok_or("no composition of these units")?;
        let (length, vmax, door_time) = self.composition_data(&name, &name);
        if let Some(id) = unit {
            let under = self.router.tail_of(train.front, &train.trail, length);
            if under.iter().map(|p| p.2 - p.1).sum::<f64>() < length - 0.01 {
                return Err("the track ends before its tail".into());
            }
            let under: Vec<Piece> = under.into_iter().map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi)).collect();
            let unit = self.trains.remove(&id).unwrap();
            if let Some(other) = conflicts(&under, &self.occupancy(None), Some(train.id)) {
                self.trains.insert(id, unit);
                return Err(format!("train {other} is in the way"));
            }
            train.changed_with = Some((change, id));
        } else {
            let composition = self.composition_of(left.iter().map(|p| &p.0)).ok_or("no composition of the units that stay")?;
            let cars = left.into_iter().flat_map(|p| p.1).collect();
            let new = NewUnit { composition, cars, front: old_rear, rear_leads: train.arrived_leads };
            train.changed_with = Some((change, self.leave_unit(train, key, new)));
        }
        (train.length, train.vmax, train.door_time) = (length, vmax, door_time);
        (train.composition, train.base_composition) = (name.clone(), name); // (a repaint is only there for the old one)
        train.cars = parts.into_iter().flat_map(|p| p.1).collect();
        train.list_turned = false;
        self.physical = None;
        Ok(())
    }

    /// The clients make the train anew, like the one that appeared (also older mods, which keep the
    /// old one until it is gone).
    pub(super) fn tell_formation(&mut self, train: &mut Train) {
        train.told_length = train.length;
        self.tell_unit_taken(train);
        let d = self.spawn_message(train);
        self.emit(msg::TRAIN_SPAWN, d);
        if let Some(driver) = train.driver {
            self.emit(msg::TRAIN_CONTROL, Data::new().with("trainId", train.id).with("playerId", driver));
        }
        self.notify_stop(train);
        for d in self.platform_messages(train) {
            self.emit(msg::TRAIN_PLATFORM, d);
        }
        if train.is_late() {
            let d = self.delay_message(train);
            self.emit(msg::TRAIN_DELAY, d);
        }
        self.tell_unit_left(train);
    }

    // -- players ---------------------------------------------------------------------------

    /// Tells the player of a train what they are to do on this trip or the next one.
    pub(super) fn plan_change(&mut self, train: &mut Train) {
        let next = Self::changes(train).next();
        let unit = next.filter(|n| n.1 == Change::Couple).and_then(|n| self.unit_for(train, n.0));
        if train.planned.as_ref().map(|p| (p.key, p.change)) == next && train.planned.as_ref().and_then(|p| p.unit) == unit {
            return;
        }
        train.planned = next.map(|(key, change)| Planned { key, change, unit, done: false });
        self.tell_planned(train);
    }

    fn tell_planned(&mut self, train: &Train) {
        let Some(driver) = train.driver else { return };
        let mut d = Data::new().with("trainId", train.id);
        match &train.planned {
            None => d = d.with("change", 0).with("tripKey", "").with("tripDay", 0).with("stopIndex", 0).with("unitId", 0),
            Some(p) => {
                let trip = &train.chain[p.key.trip];
                d = d
                    .with("change", p.change as i64)
                    .with("tripKey", trip.game_key())
                    .with("tripDay", self.clock.date_of_day(train.day_of(p.key.trip)))
                    .with("stopIndex", (trip.real[p.key.real] + 1).min(255))
                    .with("unitId", p.unit.unwrap_or(0));
            }
        }
        self.notices.push((driver, msg::TRAIN_COUPLING, d));
    }

    /// PLAYER_COUPLING: the player's game has coupled the unit, or left one. The server allows it only
    /// where it is planned. Trains couple while they roll: it waits until the train stands there.
    /// False: the game has to take it back.
    pub fn player_coupling(&mut self, train_id: u16, player_id: u16, change: i64) -> bool {
        let Some(mut train) = self.trains.remove(&train_id) else { return false };
        let ok = self.player_has_changed(&mut train, player_id, change);
        if !ok && train.driver == Some(player_id) {
            self.log.push(format!("{}: train {} ({}): player {player_id} can't couple or split it here", self.clock, train.id, train.describe()));
            train.planned = None; // told again, if it is still to come
            self.tell_planned(&train);
        }
        self.trains.insert(train_id, train);
        ok
    }

    fn player_has_changed(&mut self, train: &mut Train, player_id: u16, change: i64) -> bool {
        if train.driver != Some(player_id) {
            return false;
        }
        let at = (train.state == State::Dwell && train.stop_index < train.n_real()).then(|| train.stop_key());
        let Some(planned) = train.planned.as_mut().filter(|p| p.change as i64 == change && (p.change == Change::Split || p.unit.is_some())) else { return false };
        let near = train.target.is_some_and(|t| t.abs() <= PLAYER_STOP_TOLERANCE);
        let there = match train.state {
            State::Dwell => at == Some(planned.key),
            State::Running => near && train.exit_behind.is_none() && train.leg.as_ref().is_some_and(|l| l.stop == planned.key),
            _ => false,
        };
        planned.done |= there;
        there
    }

    /// s (real time) a player has for it once the train stands there: as long as it may stand before
    /// the AI drives. There is always a limit, or a train whose unit can't be shown would stay forever.
    fn time_to_couple(&self) -> f64 {
        if self.idle_takeover > 0.0 { self.idle_takeover } else { IDLE_TAKEOVER }
    }

    /// A player's train that still has to couple or leave a unit doesn't leave; if its driver takes
    /// too long, the server does it. True: it waits.
    pub(super) fn waits_for_coupling(&mut self, train: &mut Train, dt: f64, now: f64) -> bool {
        if !self.is_to_change(train) {
            train.player.coupling = 0.0;
            return false;
        }
        if self.clock.timescale > 0.0 {
            train.player.coupling += dt / self.clock.timescale;
        }
        let key = train.stop_key();
        let done = train.planned.as_ref().is_some_and(|p| p.done && p.key == key);
        let waits = if done { train.player.still <= 0.0 } else { train.player.coupling < self.time_to_couple() || now < train.depart_at };
        if waits {
            return true;
        }
        if train.turn_pending {
            self.turn_at_stop(train, now);
        }
        self.change_formation(train);
        self.stats.formed_for_players += !done as u64;
        false
    }
}

fn does(change: Change) -> &'static str {
    match change {
        Change::Couple => "couples a unit",
        Change::Split => "leaves a unit",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use super::super::testing::city;
    use crate::mapdata::SegId;
    use crate::world::routing::Pos;

    const GESAMT: &str = "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil";
    const PLAYER: u16 = 7;

    fn step(tr: &mut Traffic, dt: f64) {
        let sim = tr.clock.advance(dt);
        tr.update(sim);
    }

    /// From the early morning to the night the trains are as long as their trips ask for: they couple
    /// and split in the sidings. They used to keep the length of their first trip all day.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_have_the_length_of_their_trip() {
        let Some(mut tr) = city(GESAMT, 5.0 * 60.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let (mut trips, mut wrong) = (HashSet::new(), Vec::new());
        for _ in 0..(20 * 60 * 60) {
            step(&mut tr, 1.0);
            for t in tr.trains.values().filter(|t| t.state == State::Running && t.trip().is_some_and(|trip| trip.line == "U8" && !trip.is_service_run)) {
                let trip = t.trip().unwrap();
                let fits = |name: &str| (tr.composition_data(name, name).0 - t.length).abs() < 16.0;
                if trips.insert((t.id, t.trip_index)) && !trip.compositions.iter().any(|(name, w)| *w > 0.0 && fits(name)) {
                    wrong.push(format!("{} train {} ({}): {} m", tr.clock, t.id, t.describe(), t.length));
                }
            }
        }
        println!("{} trips, coupled and split {:?}", trips.len(), tr.stats.formed);
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert!(trips.len() > 300 && tr.stats.formed.iter().all(|&n| n > 3) && tr.stats.not_formed == 0);
        assert_eq!((tr.stats.removed_stuck, tr.check_overlaps()), (0, vec![]));
    }

    /// A player in a train that couples or splits on its way, right after the take-over.
    struct Drive {
        tr: Traffic,
        id: u16,
        key: StopKey,
        /// what the player was told to do
        told: Vec<Data>,
        /// the train's messages since it came to the siding
        events: Vec<(u8, Data)>,
    }

    impl Drive {
        fn new(change: Change) -> Option<Drive> {
            let mut tr = city(GESAMT, 5.0 * 60.0)?;
            tr.ensure_days();
            let wanted = |s: &crate::gamedata::Stop| if change == Change::Couple { s.couple_standing } else { s.uncouple_front_units > 0 };
            let (chain, trip, day) = tr.pending.iter().find_map(|t| {
                let trip = (1..t.chain.len()).find(|&i| t.chain[i].stops.iter().any(wanted) && t.chain[i - 1].line == "U8")?;
                Some((t.chain[trip - 1..].to_vec(), trip, t.day_of(trip - 1)))
            })?;
            assert!(trip > 0);
            let real = (0..chain[1].real.len()).find(|&i| wanted(chain[1].real_stop(i))).unwrap();
            let last = chain[0].real.len() - 2;
            let start = day as f64 * 1440.0 + chain[0].real_time(last) - 1.0;
            tr.clock.minutes = start;
            let id = tr.run_only(chain, day, last);
            let mut d = Drive { tr, id, key: StopKey { trip: 1, real }, told: vec![], events: vec![] };
            for _ in 0..240 {
                d.step(false);
                if d.tr.trains.get(&id).is_some_and(|t| t.stands_open()) {
                    break;
                }
            }
            assert_eq!(d.tr.take_over(id, PLAYER), (true, String::new()));
            Some(d)
        }

        fn train(&self) -> &Train {
            &self.tr.trains[&self.id]
        }

        /// The player drives as far as the signals let them (`drives`), or stands.
        fn step(&mut self, drives: bool) {
            if let Some(t) = self.tr.trains.get(&self.id).filter(|t| t.driver.is_some()) {
                let run = if drives && t.state == State::Running { t.target.unwrap_or(0.0).min(t.eoa - t.odo).clamp(0.0, 5.0) } else { 0.0 };
                let to: (SegId, f64) = if run > 0.0 || t.cab_rear_leads == t.rear_leads {
                    self.tr.pos_at(t, run).unwrap_or(t.front)
                } else {
                    self.tr.rear_end(t).unwrap()
                };
                let open = t.doors == super::super::train::Doors::Open && !(drives && self.tr.clock.minutes > t.depart_at);
                self.tr.player_report(self.id, PLAYER, to.0, to.1, run * 2.0, open);
            }
            step(&mut self.tr, 0.5);
            self.told.extend(self.tr.notices.drain(..).filter(|n| n.1 == msg::TRAIN_COUPLING).map(|n| n.2));
            self.events.append(&mut self.tr.events);
        }

        /// To the stop where it is to couple or split.
        fn to_the_siding(&mut self) {
            for _ in 0..(40 * 60 * 2) {
                self.step(true);
                let t = self.train();
                if t.state == State::Dwell && t.stop_key() == self.key {
                    return;
                }
            }
            panic!("never got there: {} {:?}", self.train().describe(), self.train().stop_key());
        }

        fn numbers(&self) -> Vec<String> {
            numbers_of(self.train())
        }

        /// The unit its player was told last.
        fn unit(&self) -> u16 {
            self.told.last().unwrap().int("unitId") as u16
        }

        /// The trains the clients hear of, as (gone, train).
        fn comes_and_goes(&self) -> Vec<(bool, u16)> {
            let told = self.events.iter().filter(|e| [msg::TRAIN_SPAWN, msg::TRAIN_REMOVE].contains(&e.0));
            told.map(|e| (e.0 == msg::TRAIN_REMOVE, e.1.int("trainId") as u16)).collect()
        }

        fn spawns(&self) -> Vec<&Data> {
            self.events.iter().filter(|e| e.0 == msg::TRAIN_SPAWN).map(|e| &e.1).collect()
        }

        /// It runs on for its next trip.
        fn drives_on(&mut self) {
            for _ in 0..(20 * 60 * 2) {
                self.step(true);
                if self.train().state == State::Running && self.train().trip_index > self.key.trip {
                    return;
                }
            }
            panic!("it stays: {} {:?} {:?}", self.train().describe(), self.train().state, self.train().waiting_for);
        }
    }

    fn numbers_of(train: &Train) -> Vec<String> {
        train.cars.iter().map(|c| c.value.clone()).collect()
    }

    fn sorted(mut numbers: Vec<String>) -> Vec<String> {
        numbers.sort();
        numbers
    }

    /// The player hears early which unit waits for them, couples it in the siding, and only there; for
    /// the others that train is gone, and theirs has its numbers.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_player_couples_a_unit() {
        let Some(mut d) = Drive::new(Change::Couple) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        d.step(false);
        assert_eq!(d.told.len(), 1);
        let told = d.told[0].clone();
        assert_eq!((told.int("change"), told.int("stopIndex") as usize), (1, d.train().chain[1].real[d.key.real] + 1));
        let unit = d.unit();
        let waiting = &d.tr.trains[&unit];
        assert!(waiting.is_unit() && waiting.cars.len() == 1 && waiting.composition.ends_with("_1x"), "{told:?}");
        let (unit_length, far_end) = (waiting.length, waiting.front);
        assert_eq!(d.tr.take_over(unit, PLAYER + 1).1, "only the AI drives this train");
        let m = d.tr.spawn_message(&d.tr.trains[&unit]);
        assert_eq!((m.int("unit"), m.str("tripKey"), m.num("length")), (1, "", unit_length));
        let unit_numbers = numbers_of(&d.tr.trains[&unit]);
        let (length, mut numbers) = (d.train().length, d.numbers());
        assert!(!d.tr.player_coupling(d.id, PLAYER, 1), "not at the platform");
        d.step(false);
        assert_eq!(d.told.len(), 3, "told that it doesn't count, and what is to do");
        assert_eq!(d.unit(), unit);
        d.events.clear();
        d.to_the_siding();
        let gap = d.train().target.unwrap();
        assert!(gap.abs() < 3.5, "stands before the unit: {gap} m");
        let on_sight = d.events.iter().filter(|e| e.0 == msg::ROUTE_SET && e.1.int("onSight") & 2 != 0).count();
        assert_eq!(on_sight, 1, "the route to the unit");
        d.events.clear();
        for _ in 0..60 {
            d.step(false); // 30 s
        }
        assert!(!d.tr.player_coupling(d.id, PLAYER, 2), "it is to couple, not to split");
        assert!(!d.tr.player_coupling(d.id, PLAYER + 1, 1), "not theirs");
        d.step(false);
        assert_eq!((d.train().stop_key(), d.train().length, d.spawns().len()), (d.key, length, 0));
        assert!(d.tr.trains.contains_key(&unit));
        assert!(d.tr.player_coupling(d.id, PLAYER, 1));
        d.step(false);
        d.step(false);
        assert!(!d.tr.player_coupling(d.id, PLAYER, 1), "once");
        numbers.extend(unit_numbers);
        assert_eq!(sorted(d.numbers()), sorted(numbers));
        assert!(!d.tr.trains.contains_key(&unit));
        assert_eq!(d.comes_and_goes(), [(true, unit), (false, d.id)]);
        // the train ends where the unit did
        let rear = d.tr.rear_end(d.train()).unwrap();
        assert!(rear.0 == far_end.0 && (rear.1 - far_end.1).abs() < 4.0, "{rear:?} {far_end:?}");
        let spawns = d.spawns();
        assert_eq!(spawns.len(), 1);
        assert!(spawns[0].num("length") > length + 25.0 && spawns[0].str("composition").ends_with("_3x"), "{:?}", spawns[0]);
        d.drives_on();
        assert_eq!(d.tr.stats.formed_for_players, 0);
    }

    /// In the game a train couples while it rolls, often after it stood a few metres before the unit:
    /// that counts once it stands, with the unit the player was told.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_train_couples_while_it_rolls() {
        for (short, stands) in [(0.0, 0.0), (4.0, 10.0), (15.0, 10.0), (15.0, 60.0)] {
            let Some(mut d) = Drive::new(Change::Couple) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            let what = format!("{short} m before the unit for {stands} s");
            // along the track, in the cab it comes in with
            fn roll(d: &mut Drive, at: &mut Pos, metres: f64, speed: f64) {
                at.1 += metres;
                while at.1 > d.tr.router.length(at.0) {
                    at.1 -= d.tr.router.length(at.0);
                    at.0 = d.tr.switches.next(at.0).unwrap();
                }
                d.tr.player_report(d.id, PLAYER, at.0, at.1, speed, false);
                step(&mut d.tr, 0.5);
                d.told.extend(d.tr.notices.drain(..).filter(|n| n.1 == msg::TRAIN_COUPLING).map(|n| n.2));
                d.events.append(&mut d.tr.events);
            }
            let to_stop = |d: &Drive| d.train().target.filter(|_| d.train().leg.as_ref().is_some_and(|l| l.stop == d.key));
            for _ in 0..(40 * 60 * 2) {
                if to_stop(&d).is_some_and(|t| t < short + 8.0) {
                    break;
                }
                d.step(true);
            }
            d.tr.offences.clear(); // (the way here is driven faster than allowed)
            let mut at = d.train().front;
            let mut left = to_stop(&d).unwrap();
            while left > short + 0.5 {
                roll(&mut d, &mut at, 0.5, 1.0);
                left -= 0.5;
            }
            for _ in 0..(stands * 2.0) as usize {
                roll(&mut d, &mut at, 0.0, 0.0);
            }
            assert_eq!(d.train().state, if stands > 0.0 { State::Dwell } else { State::Running }, "{what}");
            while left > 0.5 {
                roll(&mut d, &mut at, 0.5, 1.0);
                left -= 0.5;
            }
            let (told, mut numbers) = (d.told.clone(), d.numbers());
            let unit = numbers_of(&d.tr.trains[&d.unit()]);
            d.events.clear();
            assert!(d.tr.player_coupling(d.id, PLAYER, 1), "{what}: at 1 m/s");
            for _ in 0..4 {
                roll(&mut d, &mut at, 0.3, 0.6);
                assert!(d.spawns().is_empty(), "{what}: not before it stands");
            }
            for _ in 0..8 {
                if d.spawns().is_empty() {
                    roll(&mut d, &mut at, 0.0, 0.0);
                }
            }
            assert_eq!(d.spawns().len(), 1, "{what}: soon, not after the time limit");
            numbers.extend(unit);
            assert_eq!(sorted(d.numbers()), sorted(numbers), "{what}");
            assert_eq!(d.told.len(), told.len(), "{what}: not refused");
            assert_eq!((d.train().driver, d.tr.stats.formed_for_players), (Some(PLAYER), 0), "{what}");
            // now the game reports the front of the coupled train, until the player changes ends
            roll(&mut d, &mut at, 31.0, 0.0);
            for _ in 0..20 {
                roll(&mut d, &mut at, 0.0, 0.0);
            }
            assert!(d.tr.offences.is_empty() && d.train().length > 90.0, "{what}: {:?}", d.tr.offences);
            d.drives_on();
            assert_eq!(d.spawns().len(), 1, "{what}");
        }
    }

    /// The last unit as the player came in stays; the others keep their numbers.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn a_player_splits_the_train() {
        let Some(mut d) = Drive::new(Change::Split) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        d.to_the_siding();
        let parts = d.tr.parts(d.train()).unwrap();
        assert_eq!((parts.len(), d.told.len(), d.told[0].int("change")), (3, 1, 2));
        let front_stays = d.train().rear_leads == d.train().arrived_leads;
        let kept = if front_stays { &parts[1..] } else { &parts[..2] };
        let kept: Vec<String> = kept.iter().flat_map(|p| &p.1).map(|c| c.value.clone()).collect();
        let all = d.numbers();
        d.events.clear();
        assert!(d.tr.player_coupling(d.id, PLAYER, 2));
        d.step(false);
        assert_eq!(sorted(d.numbers()), sorted(kept));
        d.step(false);
        // the shorter train first, then the unit that stays where the train's front was
        let unit = d.comes_and_goes()[1].1;
        assert_eq!(d.comes_and_goes(), [(false, d.id), (false, unit)]);
        assert!(d.spawns()[0].str("composition").ends_with("_2x") && d.spawns()[1].int("unit") == 1);
        let left = &d.tr.trains[&unit];
        assert_eq!(sorted([numbers_of(left), d.numbers()].concat()), sorted(all));
        assert_eq!(d.tr.check_overlaps(), vec![]);
        assert!(d.train().length < 65.0, "{}", d.train().length);
        assert!(d.train().planned.is_none() && d.told.len() == 1, "{:?}", d.told); // (the TRAIN_SPAWN says that it counts)
        d.drives_on();
    }

    /// Who does nothing has as long as at a clear signal (in real time), then the server does it; at
    /// once if it gets the train back.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn the_server_couples_for_others() {
        let Some(mut d) = Drive::new(Change::Couple) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        d.to_the_siding();
        d.events.clear();
        d.tr.clock.timescale = 2.0;
        let (since, due) = (d.tr.clock.minutes, d.train().depart_at);
        while d.spawns().is_empty() {
            d.step(false);
            assert!(d.tr.clock.minutes < since + 60.0);
        }
        let waited = (d.tr.clock.minutes - since) * 60.0 / 2.0;
        assert!((waited - IDLE_TAKEOVER).abs() < 3.0 || waited > IDLE_TAKEOVER && d.tr.clock.minutes < due + 0.1, "{waited}");
        assert!(d.tr.clock.minutes >= due);
        assert_eq!((d.tr.stats.formed, d.tr.stats.formed_for_players), ([1, 0], 1));

        let mut d = Drive::new(Change::Split).unwrap();
        d.to_the_siding();
        d.step(false);
        assert!(d.train().length > 90.0);
        assert!(d.tr.hand_back(d.id, Some(PLAYER)));
        for _ in 0..120 {
            d.step(false);
        }
        assert!(d.train().length < 65.0, "{} {:?}", d.train().length, d.tr.stats.formed);
    }

    /// Who joins makes the train with its first unit in front: after the train has turned that is
    /// the last one of its list.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn who_joins_gets_the_units_in_their_order() {
        let Some(mut tr) = city(GESAMT, 7.0 * 60.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let (mut turned, mut mixed) = (0, 0);
        for _ in 0..(60 * 60) {
            step(&mut tr, 1.0);
            for t in tr.trains.values().filter(|t| t.list_turned && t.cab_rear_leads == t.rear_leads && t.cars.len() > 1) {
                let (name, _, cars) = tr.listed(t);
                let Some(parts) = tr.parts(t) else { continue };
                assert_eq!(cars, t.cars.iter().rev().cloned().collect::<Vec<_>>());
                assert!(tr.data.compositions[&name].vehicles.iter().eq(parts.iter().map(|p| &p.0)));
                turned += 1;
                mixed += (name != t.composition) as usize;
            }
        }
        assert!(turned > 0 && mixed > 0, "{turned} {mixed}");
    }

    #[test]
    fn draws_by_unit() {
        let car = |key: &str, value: &str| CarDraw::new(key, value);
        let cars = [car("unit", "1"), car("unit", "2"), car("pick", "A"), car("unit", "3"), car("car:X", "4"), car("unit", "5")];
        let sizes: Vec<usize> = by_unit(&cars).iter().map(|u| u.len()).collect();
        assert_eq!(sizes, [1, 1, 3, 1]);
        assert_eq!(cars_text(&cars[2..4]), "pick=A\nunit=3");
    }
}
