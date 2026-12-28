//! What players do with a train they don't drive (v25): PLAYER_USE asks to open a passenger
//! door, a window or an end door, or to fold a seat; the client's MP_Use.lua has the other half.
//!
//! The kinds below are all there is. Of a cab only its doors have one, and only while nobody
//! drives: they are the way in to take over. The client that applies a request refuses what else
//! is a cab's (only it knows the car). A train another player drives:
//! passed on to its driver, whose game does it, and everybody sees it as anything else on that
//! train. A train nobody drives: passed on to everyone; windows and seats are kept here for
//! players who join later.
//!
//! Nobody opens a locked door and nobody holds a train: doors only while the driver has that side
//! unlocked, or while the AI's train stands with open doors. Locking the side closes them all.

use std::collections::{BTreeMap, HashMap};

use mp_proto::{msg, Data};

use super::traffic::Train;
use super::{Out, World};
use crate::avatars::Place;

const DOOR: i64 = 1;
/// a window, or a door that isn't a passenger door: entry `d<index>` of PLAYER_VEHICLE, 1 closed
const WINDOW: i64 = 2;
/// entry `a<index>` of PLAYER_VEHICLE, 0 as it was built
const SEAT: i64 = 3;
/// a cab's door: as WINDOW. Every client closes them when the train departs
const CAB_DOOR: i64 = 4;

const MAX_CAR: i64 = 32;
const MAX_INDEX: i64 = 32;
const MAX_STATE: i64 = 8;

/// m from the track under the train to a player on foot: the platform, and the 5 m the game lets
/// a player reach
const REACH: f64 = 8.0;
/// m above or below it: another level of the station is further away
const REACH_HEIGHT: f64 = 5.0;

/// Windows and seats of the trains nobody drives, where they aren't as built:
/// train -> (kind, car, index) -> state.
#[derive(Default)]
pub struct Uses {
    kept: HashMap<u16, BTreeMap<(i64, i64, i64), i64>>,
}

/// The state things have when a train appears.
fn as_built(kind: i64) -> i64 {
    if kind == SEAT { 0 } else { 1 }
}

fn message(train_id: u16, (kind, car, index): (i64, i64, i64), side: i64, state: i64) -> Data {
    Data::new()
        .with("trainId", train_id)
        .with("car", car)
        .with("kind", kind)
        .with("side", side)
        .with("index", index)
        .with("state", state)
}

impl Uses {
    fn keep(&mut self, train_id: u16, thing: (i64, i64, i64), state: i64) {
        let kept = self.kept.entry(train_id).or_default();
        if state == as_built(thing.0) {
            kept.remove(&thing);
        } else {
            kept.insert(thing, state);
        }
    }

    /// TRAIN_USE for what is kept of a train.
    pub fn messages(&self, train_id: u16) -> Vec<Data> {
        self.kept.get(&train_id).into_iter().flatten().map(|(&thing, &state)| message(train_id, thing, 0, state)).collect()
    }

    pub fn forget(&mut self, train_id: u16) {
        self.kept.remove(&train_id);
    }

    pub fn retain(&mut self, there: impl Fn(u16) -> bool) {
        self.kept.retain(|id, _| there(*id));
    }

    /// Trains that don't stand with open doors have closed their cabs' doors.
    pub fn close_cab_doors(&mut self, stands: impl Fn(u16) -> bool) {
        for (_, kept) in self.kept.iter_mut().filter(|(id, _)| !stands(**id)) {
            kept.retain(|thing, _| thing.0 != CAB_DOOR);
        }
    }

    /// The train is the AI's again: its windows and seats stay as its driver last reported them
    /// (`car`, entry key, value).
    pub fn take_over_from<'a>(&mut self, train_id: u16, values: impl Iterator<Item = (u8, &'a str, f64)>) {
        for (car, key, value) in values {
            let kind = match key.as_bytes().first() {
                Some(b'd') => WINDOW,
                Some(b'a') => SEAT,
                _ => continue,
            };
            let Ok(index) = key[1..].parse::<i64>() else { continue };
            let (car, state) = (car as i64, value as i64);
            if (1..=MAX_CAR).contains(&car) && (1..=MAX_INDEX).contains(&index) && (0..=MAX_STATE).contains(&state) {
                self.keep(train_id, (kind, car, index), state);
            }
        }
    }
}

impl World {
    /// PLAYER_USE from a player who is at `place`. What isn't allowed is dropped: the player's
    /// game undoes it when nothing comes back.
    pub fn player_use(&mut self, player_id: u16, d: &Data, place: Option<Place>) -> Vec<Out> {
        let train_id = d.int("trainId") as u16;
        let (kind, car, side) = (d.int("kind"), d.int("car"), d.int("side"));
        let (index, state) = (d.int("index"), d.int("state"));
        let Some(train) = self.traffic.trains.get(&train_id) else { return Vec::new() };
        if train.driver == Some(player_id) || !(1..=MAX_CAR).contains(&car) || !(1..=MAX_INDEX).contains(&index) {
            return Vec::new();
        }
        let allowed = match kind {
            DOOR => {
                (1..=2).contains(&side)
                    && (0..=1).contains(&state)
                    && match train.driver {
                        Some(_) => self.relay.is_unlocked(train_id, car, side),
                        None => train.stands_open(),
                    }
            }
            WINDOW => (1..=MAX_STATE).contains(&state),
            SEAT => (0..=MAX_STATE).contains(&state),
            CAB_DOOR => train.driver.is_none() && (1..=MAX_STATE).contains(&state),
            _ => false,
        };
        if !allowed || !place.is_some_and(|p| self.is_at(train, &p)) {
            return Vec::new();
        }
        let thing = (kind, car, index);
        let data = message(train_id, thing, if kind == DOOR { side } else { 0 }, state);
        match train.driver {
            Some(driver) => vec![Out::reliable_to(msg::TRAIN_USE, data, vec![driver])],
            None => {
                if kind != DOOR {
                    self.uses.keep(train_id, thing, state);
                }
                vec![Out::reliable(msg::TRAIN_USE, data)]
            }
        }
    }

    /// Whether a player is in the train, or stands beside it.
    fn is_at(&self, train: &Train, place: &Place) -> bool {
        if let Some(id) = place.train_id {
            return id == train.id;
        }
        self.traffic
            .router
            .tail_of(train.front, &train.trail, train.length)
            .iter()
            .any(|&(segment, lo, hi)| self.traffic.map.is_near(segment, lo, hi, place.at, REACH, REACH_HEIGHT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_is_not_as_built() {
        let mut u = Uses::default();
        u.keep(7, (WINDOW, 1, 4), 2);
        u.keep(7, (SEAT, 2, 1), 1);
        u.keep(8, (SEAT, 1, 1), 1);
        assert_eq!(u.messages(7).len(), 2);
        u.keep(7, (WINDOW, 1, 4), 1);
        u.keep(7, (SEAT, 2, 1), 0);
        assert!(u.messages(7).is_empty(), "closed and folded again");
        u.retain(|id| id != 8);
        assert!(u.messages(8).is_empty(), "the train is gone");
    }

    #[test]
    fn windows_stay_after_the_hand_over() {
        let mut u = Uses::default();
        let values = [(1u8, "d4", 2.0), (1, "d5", 1.0), (2, "a3", 1.0), (2, "a4", 0.0), (1, "hF1", 3.0), (1, "d", 2.0), (1, "dx", 2.0), (1, "d99", 2.0), (0, "d1", 2.0), (1, "d2", 200.0)];
        u.take_over_from(7, values.into_iter());
        let kept: Vec<_> = u.messages(7).iter().map(|d| (d.int("kind"), d.int("car"), d.int("index"), d.int("state"))).collect();
        assert_eq!(kept, vec![(WINDOW, 1, 4, 2), (SEAT, 2, 3, 1)]);
    }
}
