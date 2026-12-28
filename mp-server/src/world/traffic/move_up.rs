//! Trains that stopped short of their stop point or past their exit signal, as players
//! leave them.

use super::train::{Doors, State, Train};
use super::{RemoveReason, Traffic, END_TO_BOGIE, PAST_EXIT, PLAYER_STOP_TOLERANCE, STUCK_LIMIT};
use crate::mapdata::SegId;
use crate::world::routing::Piece;
use crate::world::selfblock::Occupancy;

const PLAYER_AT_POINT: f64 = 3.0; // m: this close to its stop point it has arrived, whatever the platform's length
const AT_PLATFORM: f64 = 0.6; // share of a train at the platform for its player to have made the stop (TaskStopAtPlatform.isAtPlatform)
const AT_PLATFORM_TURNING: f64 = 0.98; // the same where it changes ends: all of it (1, of which Station.isAtPlatform takes 0.98)
const EXIT_CLEAR: f64 = 0.5; // m a train moved up stands before its exit signal at least
const MOVE_UP_SPEED: f64 = 2.0; // m/s the clients take at least to show a train move up to its stop point
const MOVE_UP_EXTRA: f64 = 8.0; // s more until it stands there for everybody

impl Traffic {
    /// Does the rear of the train still stand past a signal of the other direction, at most d
    /// metres? The game sets no route from there before the rear is past it
    /// (RouteSection.canTurnAround).
    pub(super) fn rear_past_signal(&self, train: &Train, d: f64) -> bool {
        self.signal_at_rear(train, d).is_some()
    }

    /// How far from its rear the last signal of the other direction is that a train which stopped
    /// `short` metres before its stop point stands past, though it would not stand past it there.
    pub(super) fn exit_passed(&self, train: &Train, short: f64) -> Option<f64> {
        self.signal_at_rear(train, (short - EXIT_CLEAR).min(PLAYER_STOP_TOLERANCE))
    }

    /// The way from the front of a train to `d` metres ahead of it, for a train going the other
    /// way: the segments in front of the one it is on.
    pub(super) fn reversed_ahead(&self, train: &Train, d: f64) -> Vec<SegId> {
        let mut left = d - (self.router.length(train.front.0) - train.front.1);
        let mut out = Vec::new();
        for &seg in train.route.iter().skip(1) {
            if left <= 0.0 {
                break;
            }
            let Some(back) = self.router.reverse(seg) else { break };
            out.insert(0, back);
            left -= self.router.length(seg);
        }
        out
    }

    /// Metres from the rear of the train to the furthest signal of the other direction under it, at
    /// most `d`.
    fn signal_at_rear(&self, train: &Train, d: f64) -> Option<f64> {
        let mut found = None;
        let mut left = d;
        if left <= 0.0 {
            return None;
        }
        for (seg, lo, hi) in self.router.tail_of(train.front, &train.trail, train.length).into_iter().rev() {
            let Some(rev) = self.router.reverse(seg) else { break };
            let end = hi.min(lo + left);
            let length = self.router.length(seg);
            let signals = self.layout.route_signals.get(&rev).map_or(&[][..], |v| v.as_slice());
            for at in signals.iter().map(|x| length - x.0).filter(|&at| lo < at && at < end) {
                found = Some((d - left + at - lo).max(found.unwrap_or(0.0)));
            }
            left -= hi - lo;
            if left <= 0.0 {
                break;
            }
        }
        found
    }

    /// Has a player's train made the stop it runs to, by the game's own rule: does enough of it
    /// stand at the platform (TaskStopAtPlatform.isAtPlatform, Station.isAtPlatform)? In a long
    /// siding that is far before the stop point.
    pub(super) fn is_at_stop(&self, train: &Train) -> bool {
        let to_stop = train.target.unwrap_or(f64::INFINITY);
        if to_stop <= PLAYER_AT_POINT {
            return true;
        }
        // one far from the stop point may only be waiting at a signal on the way there
        let waits = train.eoa - train.odo < to_stop - 0.5 && train.cab_rear_leads == train.rear_leads;
        if to_stop > PLAYER_STOP_TOLERANCE && waits {
            return false;
        }
        let (Some(stop), Some(leg)) = (train.stop(), &train.leg) else { return false };
        let platform = self.map.stations.get(&stop.station).and_then(|s| s.platform(&leg.platform));
        let Some((platform, (from, to))) = platform.and_then(|p| Some((p, p.range.filter(|_| !p.segments.is_empty())?))) else {
            return to_stop <= PLAYER_STOP_TOLERANCE; // the map doesn't say where it is
        };
        let last = platform.segments.len() - 1;
        let track: Vec<Piece> = platform
            .segments
            .iter()
            .enumerate()
            .map(|(i, &seg)| self.router.canonical_piece(seg, if i == 0 { from } else { 0.0 }, if i == last { to } else { self.router.length(seg) }))
            .collect();
        let turns = stop.turn_around
            || train.stop_index + 1 >= train.n_real() && train.chain.get(train.trip_index + 1).is_some_and(|t| t.stops.first().is_some_and(|s| s.turn_around));
        let share = if turns { AT_PLATFORM_TURNING } else { AT_PLATFORM };
        // the game's trains reach from bogie to bogie; at each end this much may stand outside
        let length = train.length - 2.0 * END_TO_BOGIE;
        let outside = 0.5 * (1.0 - share) * length;
        let body = self.router.tail_of(train.front, &train.trail, train.length);
        let touches = |a: f64, b: f64| {
            let mut s = 0.0; // m behind the front
            body.iter().any(|&(seg, lo, hi)| {
                let (near, far) = (a.max(s), b.min(s + hi - lo));
                let piece = self.router.canonical_piece(seg, hi - (far - s), hi - (near - s));
                s += hi - lo;
                near < far && track.iter().any(|t| t.0 == piece.0 && piece.1 < t.2 && t.1 < piece.2)
            })
        };
        touches(END_TO_BOGIE, END_TO_BOGIE + outside) && touches(END_TO_BOGIE + length - outside, END_TO_BOGIE + length)
    }

    /// A train of the server's that a player left past the signal it leaves by (it stopped short,
    /// `exit_behind`) moves up to its stop point, with its doors closed. Here it does so at once.
    /// The clients see it from the cab it came in with until it is there, so that their trains roll
    /// up; then the driver changes ends. True: it does nothing else meanwhile.
    pub(super) fn move_up(&mut self, train: &mut Train, now: f64, occupancy: &mut Occupancy) -> bool {
        if let Some(until) = train.moving_up {
            if now < until {
                return true;
            }
            train.moving_up = None;
            Self::change_cab(train, now);
            if std::mem::take(&mut train.reopens) && train.state == State::Dwell {
                self.open_doors(train, false);
            }
            return false;
        }
        let Some(exit) = train.exit_behind else { return false };
        train.speed = 0.0;
        match train.doors {
            Doors::Open => {
                train.reopens = true;
                self.close_doors(train, now);
                return true;
            }
            Doors::Closing if now < train.closing_until => return true,
            _ => train.doors = Doors::Closed,
        }
        let keep_apart = std::mem::replace(&mut self.keep_apart, true);
        self.look_around(train);
        self.keep_apart = keep_apart;
        let metres = train.short.min(train.player.room_back);
        if metres < train.odo - exit + EXIT_CLEAR {
            // another train stands there: as soon as it is gone
            train.waiting_for = Some(PAST_EXIT);
            let since = *train.signal_wait.get_or_insert(now);
            if (now - since) * 60.0 > STUCK_LIMIT {
                self.remove(train, RemoveReason::Stuck);
            }
            return true;
        }
        train.signal_wait = None;
        self.move_back(train, metres);
        self.stats.moved_up += 1;
        self.log.push(format!("{}: train {} ({}) moved up by {metres:.0} m: it stood past its exit signal", self.clock, train.id, train.describe()));
        for piece in self.router.tail_of(train.front, &train.trail, train.length) {
            let (seg, lo, hi) = self.router.canonical_piece(piece.0, piece.1, piece.2);
            occupancy.entry(seg).or_default().push((lo, hi, train.id));
        }
        self.physical = None;
        train.cab_rear_leads = !train.rear_leads;
        train.moving_up = Some(now + (metres / MOVE_UP_SPEED + MOVE_UP_EXTRA) / 60.0);
        true
    }

    /// Give up the path behind route distance s, a stop point, with its routes (another path).
    pub(super) fn drop_ahead(&mut self, train: &mut Train, s: f64) {
        train.ahead_end = false;
        train.ahead_from = f64::MIN;
        if s <= 0.0 {
            train.next_leg = None;
        }
        train.ahead.clear();
        let end = train.odo + s;
        self.cancel_routes(train, &mut |_, e| e.odo < end - 0.5);
        train.reserved.retain(|p| p.3 <= end + 0.01);
        train.locks.retain(|l| l.1 <= end + 0.01);
        train.vias.retain(|v| v.1 < end - 0.5);
        if train.eoa > end {
            train.eoa = end;
            train.eoa_is_signal = false;
        }
        train.target = Some(s);
        let mut at = -train.front.1;
        let n = train.route.iter().position(|&seg| {
            at += self.router.length(seg);
            at >= s - 1e-6
        });
        train.route.truncate(n.map_or(train.route.len(), |n| n + 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use mp_proto::msg;
    use super::super::testing::city;
    use crate::world::routing::{Pos, Switches};

    /// Players at an end station, with the switches as their games have them: set by the routes
    /// the server sends, and by nothing else.
    struct ShortStop {
        tr: Traffic,
        switches: Switches,
        id: u16,
        at: Pos, // where the player's cab is
        set: Vec<String>, // signals of the train's routes
    }

    impl ShortStop {
        fn step(&mut self) {
            self.tr.clock.advance(0.5);
            self.tr.update(0.5);
            for (kind, d) in std::mem::take(&mut self.tr.events) {
                if kind == msg::ROUTE_SET {
                    let signal = &self.tr.map.signals[self.tr.map.signal_index[d.str("signal")]];
                    self.switches.set_path(&signal.routes[d.int("route") as usize - 1].segments);
                    if d.int("trainId") == self.id as i64 {
                        self.set.push(signal.name.clone().unwrap_or_default());
                    }
                }
            }
            assert_eq!(self.tr.check_overlaps(), vec![], "{}", self.tr.clock);
        }

        fn train(&self) -> &Train {
            &self.tr.trains[&self.id]
        }

        /// The player stands in the cab for a while.
        fn stand(&mut self, player: u16, seconds: f64) {
            for _ in 0..(seconds * 2.0) as usize {
                self.tr.player_report(self.id, player, self.at.0, self.at.1, 0.0, false);
                self.step();
            }
        }

        /// The player walks to the other cab.
        fn change_ends(&mut self) {
            let t = self.train();
            self.at = if t.cab_rear_leads == t.rear_leads { self.tr.rear_end(t).unwrap() } else { t.front };
        }

        /// A player's game on the Gesamt map: into the platform, `short` metres before its stop point.
        fn new(station: &str, platform: &str, short: f64) -> Option<ShortStop> {
            let mut tr = city("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 15.5 * 60.0)?;
            tr.idle_takeover = 0.0;
            tr.wrong_way_take_back = 60.0;
            let switches = Switches::new(tr.map.clone());
            let mut s = ShortStop { tr, switches, id: 0, at: (0, 0.0), set: vec![] };
            let mut seen = HashSet::new();
            for _ in 0..(90 * 60 * 2) {
                s.step();
                let comes = |t: &&Train| {
                    let mut stops = t.chain.iter().skip(t.trip_index).take(2).enumerate().flat_map(|(i, trip)| (if i == 0 { t.stop_index + 1 } else { 0 }..trip.real.len()).map(|k| trip.real_stop(k)));
                    // (the siding is asked for by its number, the terminus may get either)
                    stops.by_ref().take(3).any(|x| x.station == station && (station == "HMS" || x.platform.as_deref() == Some(platform)))
                };
                let free = |t: &&Train| t.state == State::Dwell && t.driver.is_none() && !t.is_hidden() && !t.turn_pending && !seen.contains(&t.id);
                let Some(id) = s.tr.trains.values().filter(free).find(comes).map(|t| t.id) else { continue };
                seen.insert(id);
                if !s.tr.take_over(id, 7).0 {
                    continue;
                }
                s.id = id;
                if s.drive_in(station, platform, short) {
                    s.set.clear();
                    return Some(s);
                }
                s.tr.hand_back(id, Some(7));
            }
            panic!("no train to {station}/{platform}");
        }

        fn drive_in(&mut self, station: &str, platform: &str, short: f64) -> bool {
            let mut v = 0.0f64;
            for _ in 0..(12 * 60 * 2) {
                let Some(t) = self.tr.trains.get(&self.id).filter(|t| t.driver == Some(7)) else { return false };
                let here = t.stop().is_some_and(|x| x.station == station) && t.leg.as_ref().is_some_and(|l| l.platform == platform);
                let before = if here { short } else { 0.0 };
                let way = t.target.unwrap_or(0.0) - before;
                if here && way < 0.1 {
                    self.at = t.front;
                    self.stand(7, 0.5);
                    return true;
                }
                if t.state == State::Dwell && t.turn_pending {
                    return false; // the other platform
                }
                let waits = t.state == State::Dwell && self.tr.clock.minutes < t.depart_at;
                let goal = if waits { 0.0 } else { way.min(if t.eoa - t.odo < t.target.unwrap() - 0.5 { t.eoa - t.odo - 1.0 } else { way }).max(0.0) };
                v = (v + 0.35).min(12.0).min((1.2 * goal).sqrt());
                let ds = (v * 0.5).max(0.05).min(goal);
                let at = self.tr.pos_at(t, ds).unwrap();
                self.tr.player_report(self.id, 7, at.0, at.1, if ds < 0.02 { 0.0 } else { v }, false);
                self.step();
            }
            false
        }

        /// The player drives out of HMS as soon as the signal allows it, where the switches in
        /// their game lead: the track they get to.
        fn drive_out(&mut self, player: u16) -> SegId {
            self.at = self.train().front;
            let mut v = 0.0f64;
            for _ in 0..(15 * 60 * 2) {
                let t = self.train();
                assert_eq!(t.driver, Some(player));
                if v > 0.0 || self.tr.clock.minutes >= t.depart_at && t.eoa - t.odo > 100.0 {
                    v = (v + 0.35).min(8.0);
                }
                self.at.1 += v * 0.5;
                while self.at.1 > self.tr.router.length(self.at.0) {
                    self.at.1 -= self.tr.router.length(self.at.0);
                    let switches = if self.at.0 == 351 { &self.switches } else { &self.tr.switches };
                    self.at.0 = switches.next(self.at.0).unwrap();
                }
                self.tr.player_report(self.id, player, self.at.0, self.at.1, v, false);
                self.step();
                assert!(self.tr.offences.is_empty(), "{:?}", self.tr.offences);
                if [365, 280].contains(&self.at.0) {
                    return self.at.0;
                }
            }
            panic!("train {} never left: {:?}", self.id, self.train().waiting_for);
        }

        /// The AI has the train: until it can be taken over, at most `seconds`.
        fn taken_over(&mut self, player: u16, seconds: usize) -> bool {
            for _ in 0..seconds * 2 {
                self.step();
                let t = self.train();
                if t.doors != Doors::Closing && self.tr.take_over(self.id, player).0 {
                    self.tr.offences.clear();
                    return true;
                }
            }
            false
        }
    }

    const RIGHT_TRACK: SegId = 365; // from HMS towards PB; 280 is the one the trains come in on

    /// A player stops at HMS/2 before the whole train is past the exit signal, and hands it back.
    /// The way out can't be set from there: the switches of the clients would still lead to the
    /// track it came in on. So it moves up to its stop point first, and the next player gets out.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_left_past_their_exit_signal_move_up() {
        // handed back while the track is still set as it came in, after the server turned the
        // train, and after its player changed ends
        for (short, stands, other_cab) in [(12.0, 4.0, false), (12.0, 20.0, false), (12.0, 20.0, true), (28.0, 60.0, true), (28.0, 20.0, false)] {
            let Some(mut s) = ShortStop::new("HMS", "2", short) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            let what = format!("{short} m short, left after {stands} s, other cab {other_cab}");
            let arrived = s.at;
            s.stand(7, stands);
            if other_cab {
                s.change_ends();
                s.stand(7, 20.0);
            }
            assert_eq!(s.train().state, State::Dwell, "{what}");
            assert!(s.set.is_empty(), "{what}: no way out from where it stands");
            assert!(s.tr.hand_back(s.id, Some(7)));
            let mut shown = vec![];
            for _ in 0..120 {
                s.step();
                let (_, seg, d, _, rear) = s.tr.snapshot().into_iter().find(|x| x.0 == s.id).unwrap();
                if s.train().moving_up.is_some() {
                    shown.push((seg, d, rear));
                    assert_ne!(s.train().doors, Doors::Open, "{what}");
                    assert!(!s.tr.take_over(s.id, 8).0, "{what}: not while it moves");
                }
            }
            // for the clients it moves up the way it came, by what it stopped short
            assert!(shown.len() >= (short / MOVE_UP_SPEED) as usize * 2, "{what}: {}", shown.len());
            assert!(shown.iter().all(|x| x.0 == arrived.0 && (x.1 - arrived.1 - short).abs() < 0.2), "{what}: {arrived:?} {:?}", shown[0]);
            assert_eq!(s.tr.stats.moved_up, 1);
            assert!(s.taken_over(8, 60), "{what}");
            assert_eq!(s.drive_out(8), RIGHT_TRACK, "{what}");
            assert!(s.set.iter().any(|x| x == "HMS#A2"), "{what}");
        }
    }

    /// One that stopped before its exit signal, or at its stop point, stays where it is.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_left_before_their_exit_signal_stay() {
        for short in [0.0, 6.0] {
            let Some(mut s) = ShortStop::new("HMS", "2", short) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            s.stand(7, 20.0);
            s.tr.hand_back(s.id, Some(7));
            assert!(s.taken_over(8, 60));
            assert_eq!(s.tr.stats.moved_up, 0);
            assert_eq!(s.drive_out(8), RIGHT_TRACK, "{short} m short");
        }
    }

    /// Another train stands where it would move up to: it waits, and nobody gets it meanwhile.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_move_up_when_the_track_is_free() {
        let Some(mut s) = ShortStop::new("HMS", "2", 12.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let other = *s.tr.trains.keys().find(|&&id| id != s.id).unwrap();
        let mut t = s.tr.trains.remove(&other).unwrap();
        (t.front, t.trail, t.route, t.length) = ((s.at.0, s.at.1 + 8.0), vec![s.at.0], vec![s.at.0], 6.0);
        (t.state, t.driver, t.parked) = (State::Dwell, Some(99), true);
        (t.player.report, t.player.report_new) = (None, false);
        s.tr.cancel_all_routes(&mut t);
        t.held.clear();
        t.reserved.clear();
        t.locks.clear();
        s.tr.trains.insert(other, t);
        s.stand(7, 20.0);
        s.tr.hand_back(s.id, Some(7));
        assert!(!s.taken_over(8, 120));
        assert_eq!(s.tr.stats.moved_up, 0);
        assert!(s.set.is_empty());
        s.tr.trains.remove(&other);
        assert!(s.taken_over(8, 90));
        assert_eq!(s.tr.stats.moved_up, 1);
        assert_eq!(s.drive_out(8), RIGHT_TRACK);
    }

    /// Who keeps such a train gets no way out either, before it stands before the signal: their
    /// game puts it back there when they change ends, or they move up in the cab they came in with.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn kept_trains_get_their_way_out_before_their_exit_signal() {
        for put_back in [true, false] {
            let Some(mut s) = ShortStop::new("HMS", "2", 12.0) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            s.stand(7, 5.0);
            assert_eq!(s.train().state, State::Dwell);
            if put_back {
                s.stand(7, 40.0);
                assert!(s.train().turn_pending, "they may still move up");
                s.change_ends();
            } else {
                while s.train().state == State::Dwell {
                    s.stand(7, 1.0); // until it is due
                }
            }
            s.stand(7, 30.0);
            let exit = s.train().exit_behind.expect("it stands past the signal");
            assert!(s.set.is_empty(), "put back {put_back}: {:?}", s.set);
            if put_back {
                let t = s.train();
                let d = t.odo - exit + 5.0;
                let tail = s.tr.router.tail_of(t.front, &t.trail, d);
                let &(seg, lo, _) = tail.last().unwrap();
                s.at = (seg, lo);
            } else {
                for _ in 0..12 {
                    s.at.1 += 1.0;
                    s.tr.player_report(s.id, 7, s.at.0, s.at.1, 1.0, false);
                    s.step();
                }
            }
            s.stand(7, 5.0);
            assert!(s.train().exit_behind.is_none(), "put back {put_back}");
            assert!(s.tr.offences.is_empty(), "{:?}", s.tr.offences);
            if !put_back {
                s.change_ends();
                s.stand(7, 5.0);
            }
            let front = s.train().front;
            assert!(front.0 == s.at.0 && (front.1 - s.at.1).abs() < 0.2, "put back {put_back}: {front:?} {:?}", s.at);
            assert_eq!(s.drive_out(7), RIGHT_TRACK, "put back {put_back}");
        }
    }

    /// In a long siding a train has made its stop once all of it is in there, as in the game:
    /// its player changes ends there and drives on, or the AI does.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_far_from_the_stop_point_of_a_siding_go_on() {
        for (short, kept) in [(20.0, true), (60.0, true), (110.0, true), (60.0, false), (110.0, false)] {
            let Some(mut s) = ShortStop::new("PB", "4", short) else {
                println!("SKIP: no Gesamt data");
                return;
            };
            s.stand(7, 5.0);
            assert_eq!(s.train().state, State::Dwell, "{short} m short: it has made its stop");
            let mut t = s.tr.trains.remove(&s.id).unwrap();
            if short > PLAYER_STOP_TOLERANCE {
                let (state, eoa) = (t.state, t.eoa);
                (t.state, t.eoa) = (State::Running, t.odo + 5.0);
                assert!(!s.tr.is_at_stop(&t), "{short} m short: it may be waiting at a signal");
                (t.state, t.eoa) = (state, eoa);
            }
            if short == 110.0 {
                // 225 m of track, a train of 94 m: all of it is in there up to 130 m before the stop point
                let front = t.front;
                for (further, all_in) in [(15.0, true), (25.0, false)] {
                    (t.front.1, t.target) = (front.1 - further, Some(short + further));
                    t.eoa = t.odo + short + further;
                    assert_eq!(s.tr.is_at_stop(&t), all_in, "{further} m before {front:?}");
                }
                (t.front, t.target, t.eoa) = (front, Some(short), t.odo + short);
            }
            s.tr.trains.insert(s.id, t);
            if kept {
                s.stand(7, 15.0);
                assert!(short < PLAYER_STOP_TOLERANCE || s.train().turn_pending || s.tr.clock.minutes >= s.train().depart_at, "{short} m short: they may still drive on");
                s.change_ends();
            } else {
                s.tr.hand_back(s.id, Some(7));
            }
            for _ in 0..(12 * 60 * 2) {
                if kept {
                    s.tr.player_report(s.id, 7, s.at.0, s.at.1, 0.0, false);
                }
                s.step();
                if s.set.iter().any(|x| x == "PB#K4") {
                    break;
                }
            }
            assert!(s.set.iter().any(|x| x == "PB#K4"), "{short} m short, kept {kept}: {:?}", s.train().waiting_for);
            assert_eq!(s.tr.stats.moved_up, 0);
        }
    }

    /// The platforms of the maps are where the trains stop, so the game's rule holds there.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_at_their_stop_points_are_at_the_platform() {
        for name in ["Berlin", "Hamburg", "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil"] {
            let Some(mut tr) = city(name, 15.5 * 60.0) else {
                println!("SKIP: no {name} data");
                continue;
            };
            let mut seen = HashMap::new();
            for _ in 0..(12 * 60) {
                tr.clock.advance(1.0);
                tr.update(1.0);
                let stopped: Vec<u16> = tr.trains.values().filter(|t| t.state == State::Running && t.target.is_some_and(|x| x < 60.0) && t.speed > 0.0).map(|t| t.id).collect();
                for id in stopped {
                    let mut t = tr.trains.remove(&id).unwrap();
                    let (front, route, trail, odo) = (t.front, t.route.clone(), t.trail.clone(), t.odo);
                    let left = t.target.unwrap();
                    // as if it stood at its stop point, which it takes to be 10 m further on
                    let mut trail_there = trail.clone();
                    let mut d = front.1 + left;
                    for (i, &seg) in route.iter().enumerate() {
                        if i > 0 {
                            trail_there.push(seg);
                        }
                        t.front = (seg, d.min(tr.router.length(seg)));
                        if d <= tr.router.length(seg) {
                            break;
                        }
                        d -= tr.router.length(seg);
                    }
                    t.trail = trail_there;
                    t.target = Some(10.0);
                    let leg = t.leg.as_ref().unwrap().platform.clone();
                    let place = format!("{}/{leg}", t.stop().unwrap().station);
                    seen.insert(place, tr.is_at_stop(&t));
                    (t.front, t.route, t.trail, t.odo, t.target) = (front, route, trail, odo, Some(left));
                    tr.trains.insert(id, t);
                }
            }
            let not: Vec<&String> = seen.iter().filter(|x| !x.1).map(|x| x.0).collect();
            println!("{name}: {} platforms, not at the platform: {not:?}", seen.len());
            assert!(seen.len() > 20 && not.is_empty(), "{name}: {not:?} of {}", seen.len());
        }
    }
}
