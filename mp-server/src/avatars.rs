//! Player avatars (v13): every player's client reports where its player is
//! (PLAYER_AVATAR, unreliable, 10 Hz while moving, 1 Hz while still); the server passes
//! the newest report of each player on to the players near it, batched (AVATARS, every
//! FLUSH_INTERVAL). The character a player appears as comes once, reliably (PLAYER_LOOK),
//! and is passed on to everyone, and to players who join later.
//!
//! "Near" is the distance between the world positions the two players last reported
//! (AVATAR_RANGE). A player in a train or a cab reports the world position too, so the
//! server needs no map for this. An avatar without a place (state 0: loading, no body)
//! goes to everyone, so it disappears everywhere at once.
//!
//! For the track plan, which shows the whole map, everyone is also told where all the others
//! are, however far (PLAYER_PLACES, v29, every PLACES_INTERVAL): only the place, no figure.
//!
//! Knows nothing of trains and needs no world: also on a server without traffic.

use std::collections::HashMap;

use mp_proto::protocol::AVATAR;
use mp_proto::{Data, Val};

/// m: players further apart do not get each other's avatar
pub const AVATAR_RANGE: f64 = 500.0;
/// s between AVATARS batches
pub const FLUSH_INTERVAL: f64 = 0.1;
/// s between PLAYER_PLACES: 13 bytes a player, so little enough for everyone on the map
pub const PLACES_INTERVAL: f64 = 2.0;
/// avatars per AVATARS message (50 bytes each)
pub const AVATARS_PER_MESSAGE: usize = 100;
pub const MAX_CHARACTER_LENGTH: usize = 64;

pub const STATE_NONE: i64 = 0;
pub const STATE_RIDING: i64 = 2;
pub const STATE_CAB: i64 = 3;
pub const STATE_SEATED: i64 = 4;

struct Avatar {
    /// the report as it is passed on (with the player's id)
    data: Data,
    seq: u16,
    /// changed since the last batch
    fresh: bool,
}

impl Avatar {
    fn placed(&self) -> bool {
        self.data.int("state") != STATE_NONE
    }

    fn position(&self) -> (f64, f64, f64) {
        (self.data.num("x"), self.data.num("y"), self.data.num("z"))
    }
}

/// Where a player is.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// the train the player is in, None: on foot outside
    pub train_id: Option<u16>,
    /// in the world, m
    pub at: [f64; 3],
}

#[derive(Default)]
pub struct Avatars {
    avatars: HashMap<u16, Avatar>,
    /// player -> character content name (PLAYER_LOOK)
    looks: HashMap<u16, String>,
}

fn distance(a: (f64, f64, f64), b: (f64, f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) + (a.2 - b.2).powi(2)).sqrt()
}

impl Avatars {
    /// PLAYER_AVATAR from `player_id`. Older reports (by `seq`, reordered) are dropped.
    pub fn report(&mut self, player_id: u16, d: &Data) {
        let seq = d.int("seq") as u16;
        if let Some(old) = self.avatars.get(&player_id) {
            let delta = seq.wrapping_sub(old.seq);
            if delta == 0 || delta >= 0x8000 {
                return;
            }
        }
        let state = d.int("state");
        let mut data = Data::new().with("id", player_id);
        for (name, _) in AVATAR {
            match d.get(name) {
                Some(v) => data.set(name, v.clone()),
                None => data.set(name, 0),
            }
        }
        if !(STATE_NONE..=STATE_SEATED).contains(&state) {
            data.set("state", STATE_NONE);
        }
        if data.int("state") < STATE_RIDING {
            data.set("trainId", 0);
        }
        self.avatars.insert(player_id, Avatar { data, seq, fresh: true });
    }

    /// PLAYER_LOOK from `player_id`: kept, and returned as the message for everyone else
    /// (None: unchanged).
    pub fn look(&mut self, player_id: u16, d: &Data) -> Option<Data> {
        let character = crate::server::sanitize(d.str("character"), MAX_CHARACTER_LENGTH);
        if self.looks.get(&player_id) == Some(&character) {
            return None;
        }
        self.looks.insert(player_id, character.clone());
        Some(Data::new().with("playerId", player_id).with("character", character))
    }

    /// The looks of everyone but `player_id` (a player who just joined).
    pub fn looks_for(&self, player_id: u16) -> Vec<Data> {
        let mut ids: Vec<u16> = self.looks.keys().copied().filter(|id| *id != player_id).collect();
        ids.sort();
        ids.into_iter().map(|id| Data::new().with("playerId", id).with("character", self.looks[&id].as_str())).collect()
    }

    /// Where a player last reported to be. None: no place (loading), or no report yet.
    pub fn place(&self, player_id: u16) -> Option<Place> {
        let a = self.avatars.get(&player_id).filter(|a| a.placed())?;
        let (x, y, z) = a.position();
        let riding = a.data.int("state") >= STATE_RIDING;
        Some(Place { train_id: riding.then(|| a.data.int("trainId") as u16), at: [x, y, z] })
    }

    pub fn player_left(&mut self, player_id: u16) {
        self.avatars.remove(&player_id);
        self.looks.remove(&player_id);
    }

    /// The AVATARS messages for this batch, per player: the avatars that changed since the
    /// last batch and are near it (or have no place). Players without a place of their own
    /// get nothing but the avatars without a place.
    pub fn flush(&mut self, players: &[u16]) -> Vec<(u16, Data)> {
        let mut fresh: Vec<u16> = self.avatars.iter().filter(|(_, a)| a.fresh).map(|(id, _)| *id).collect();
        if fresh.is_empty() {
            return Vec::new();
        }
        fresh.sort();
        let mut out = Vec::new();
        for &to in players {
            let here = self.avatars.get(&to).filter(|a| a.placed()).map(|a| a.position());
            let list: Vec<Data> = fresh
                .iter()
                .filter(|id| **id != to)
                .filter_map(|id| self.avatars.get(id))
                .filter(|a| !a.placed() || here.is_some_and(|h| distance(h, a.position()) <= AVATAR_RANGE))
                .map(|a| a.data.clone())
                .collect();
            for chunk in list.chunks(AVATARS_PER_MESSAGE) {
                out.push((to, Data::new().with("avatars", Val::List(chunk.to_vec()))));
            }
        }
        for id in fresh {
            if let Some(a) = self.avatars.get_mut(&id) {
                a.fresh = false;
            }
        }
        out
    }

    /// The PLAYER_PLACES messages, per player: where all the other players with a place are.
    /// An empty list too, so that who has no place any more leaves the others' track plans.
    pub fn places(&self, players: &[u16]) -> Vec<(u16, Data)> {
        if players.len() < 2 {
            return Vec::new();
        }
        let placed: Vec<(u16, Data)> = players
            .iter()
            .filter_map(|id| self.avatars.get(id).filter(|a| a.placed()).map(|a| (*id, &a.data)))
            .map(|(id, d)| {
                let mut place = Data::new().with("id", id);
                for name in ["state", "x", "y", "trainId"] {
                    place.set(name, d.get(name).cloned().unwrap_or(Val::Int(0)));
                }
                (id, place)
            })
            .collect();
        players
            .iter()
            .map(|&to| {
                let list: Vec<Data> = placed.iter().filter(|(id, _)| *id != to).map(|(_, p)| p.clone()).collect();
                (to, Data::new().with("players", Val::List(list)))
            })
            .collect()
    }

    pub fn count(&self) -> usize {
        self.avatars.values().filter(|a| a.placed()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mp_proto::{encode, msg};

    fn report(seq: i64, state: i64, x: f64) -> Data {
        Data::new()
            .with("seq", seq)
            .with("state", state)
            .with("x", x)
            .with("y", 10.0)
            .with("z", 30.0)
            .with("yaw", 90.0)
            .with("speed", 1.5)
            .with("trainId", 7)
            .with("car", 2)
            .with("segment", 100)
            .with("distance", 12.5)
            .with("lx", 3.25)
            .with("ly", -0.5)
            .with("lz", 1.1)
            .with("lyaw", 180.0)
    }

    fn ids(out: &[(u16, Data)], to: u16) -> Vec<i64> {
        out.iter().filter(|(p, _)| *p == to).flat_map(|(_, d)| d.list("avatars").iter().map(|a| a.int("id"))).collect()
    }

    #[test]
    fn near_players_only() {
        let mut a = Avatars::default();
        let players = [1, 2, 3, 4];
        a.report(1, &report(1, 1, 0.0));
        a.report(2, &report(1, 2, 300.0));
        a.report(3, &report(1, 1, 2000.0));
        // 4 is still loading: no report
        let out = a.flush(&players);
        assert_eq!(ids(&out, 1), vec![2], "1 sees 2 (300 m), not 3 (2 km)");
        assert_eq!(ids(&out, 2), vec![1]);
        assert!(ids(&out, 3).is_empty(), "3 is alone");
        assert!(ids(&out, 4).is_empty(), "4 has no place: sees nobody");
        let two = &out.iter().find(|(p, _)| *p == 1).unwrap().1.list("avatars")[0];
        assert_eq!((two.int("state"), two.int("trainId"), two.int("car")), (2, 7, 2), "in a train: train and car");
        assert_eq!((two.num("lx"), two.num("lyaw"), two.num("distance")), (3.25, 180.0, 12.5));

        assert!(a.flush(&players).is_empty(), "nothing changed: nothing sent");
        a.report(2, &report(2, 1, 310.0));
        let out = a.flush(&players);
        assert_eq!(ids(&out, 1), vec![2], "only what changed");
        assert_eq!(out.iter().find(|(p, _)| *p == 1).unwrap().1.list("avatars")[0].int("trainId"), 0, "on foot: no train");

        a.report(1, &report(2, STATE_SEATED, 0.0));
        let out = a.flush(&players);
        let one = &out.iter().find(|(p, _)| *p == 2).unwrap().1.list("avatars")[0];
        assert_eq!((one.int("state"), one.int("trainId"), one.num("lx")), (4, 7, 3.25), "on a seat: the train and the seat's place");

        a.report(2, &report(1, 1, 0.0));
        assert!(a.flush(&players).is_empty(), "an older report is dropped");
        a.report(2, &report(2, 1, 0.0));
        assert!(a.flush(&players).is_empty(), "so is the same one");

        // 4 comes in; 2 loads a new map (no place): everyone hears of it
        a.report(4, &report(1, 1, 1990.0));
        a.report(2, &report(3, 0, 0.0));
        let out = a.flush(&players);
        assert_eq!(ids(&out, 1), vec![2], "4 is far from 1");
        assert_eq!(ids(&out, 3), vec![2, 4], "3 sees 4 (10 m) and hears that 2 is gone");
        assert_eq!(ids(&out, 4), vec![2]);

        a.player_left(3);
        a.report(4, &report(2, 1, 1995.0));
        assert!(ids(&a.flush(&[1, 2, 4]), 3).is_empty(), "who left gets nothing");
        assert_eq!(a.count(), 2);

        let mut w = Avatars::default();
        w.report(1, &report(65535, 1, 0.0));
        w.report(1, &report(0, 1, 5.0));
        w.report(2, &report(1, 1, 0.0));
        w.report(3, &report(1, 9, 0.0));
        let out = w.flush(&[1, 2, 3]);
        let to2 = &out.iter().find(|(p, _)| *p == 2).unwrap().1.list("avatars")[0];
        assert_eq!((to2.int("id"), to2.num("x")), (1, 5.0), "sequence numbers wrap");
        let to1: Vec<(i64, i64)> = out
            .iter()
            .filter(|(p, _)| *p == 1)
            .flat_map(|(_, d)| d.list("avatars").iter().map(|a| (a.int("id"), a.int("state"))))
            .collect();
        assert_eq!(to1, vec![(2, 1), (3, 0)], "unknown state: none");
    }

    #[test]
    fn looks() {
        let mut a = Avatars::default();
        let m = a.look(5, &Data::new().with("playerId", 99).with("character", "MH_Sarah")).unwrap();
        assert_eq!((m.int("playerId"), m.str("character")), (5, "MH_Sarah"), "the sender's id, not the one it wrote");
        assert!(a.look(5, &Data::new().with("character", "MH_Sarah")).is_none(), "unchanged: not again");
        a.look(6, &Data::new().with("character", "MH_\u{1}Lucas"));
        let for7: Vec<String> = a.looks_for(7).iter().map(|d| format!("{}={}", d.int("playerId"), d.str("character"))).collect();
        assert_eq!(for7, vec!["5=MH_Sarah", "6=MH_ Lucas"], "a new player gets everyone's, control characters replaced");
        assert_eq!(a.looks_for(5).len(), 1, "not its own");
        a.player_left(5);
        assert_eq!(a.looks_for(7).len(), 1);
    }

    #[test]
    fn places_of_everyone() {
        let mut a = Avatars::default();
        a.report(1, &report(1, 1, 0.0));
        a.report(2, &report(1, 2, 5000.0));
        a.report(3, &report(1, 0, 9.0));
        let out = a.places(&[1, 2, 3, 4]);
        let ids = |to: u16| -> Vec<i64> {
            out.iter().filter(|(p, _)| *p == to).flat_map(|(_, d)| d.list("players").iter().map(|a| a.int("id"))).collect()
        };
        assert_eq!(out.len(), 4, "everyone is told, the loading ones too");
        assert_eq!(ids(1), vec![2], "however far, not itself, only who has a place");
        assert_eq!(ids(3), vec![1, 2]);
        let far = &out[0].1.list("players")[0];
        assert_eq!((far.int("state"), far.num("x"), far.num("y"), far.int("trainId")), (2, 5000.0, 10.0, 7));
        assert!(encode(msg::PLAYER_PLACES, &out[0].1, None).is_ok());
        assert!(a.places(&[1]).is_empty(), "alone: nothing to tell");
    }

    #[test]
    fn batch_size() {
        let mut a = Avatars::default();
        let players: Vec<u16> = (1..=250).collect();
        for &p in &players {
            a.report(p, &report(1, 1, p as f64));
        }
        let out = a.flush(&players);
        let to_one: Vec<&Data> = out.iter().filter(|(p, _)| *p == 1).map(|(_, d)| d).collect();
        assert_eq!(to_one.len(), 3, "249 avatars in 3 messages");
        for d in to_one {
            let bytes = encode(msg::AVATARS, d, None).unwrap();
            assert!(bytes.len() < 0x3FFF, "{} bytes", bytes.len());
        }
    }
}
