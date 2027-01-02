//! Day plans, and trains that appear and disappear.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use mp_proto::{msg, Data};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use super::authority::conflicts;
use super::planning::StopSpec;
use super::train::{Doors, Held, Leg, Player, State, StopKey, Train};
use super::{RemoveReason, Traffic};
use crate::gamedata::{in_the_way, waits_for_the_morning, Timetable};
use crate::mapdata::SegId;
use crate::world::routing::{Piece, Pos};
use crate::world::selfblock::{taken, Occupancy};

const SPAWN_FROM: f64 = 1.5; // min before the departure a train may appear (ControlCenter.spawnBeforeDepartureMax)
const SPAWN_UNTIL: f64 = 0.5; // min before the departure it no longer may (spawnBeforeDepartureMin)
const SPAWN_AT_START: f64 = 8.0; // min before their departure trains appear when the world starts (spawnBeforeDepartureMaxInitial)
const SPAWN_BEHIND: f64 = 200.0; // m behind a new train to the signal its route starts at (_spawn_lockPlatformRoute)
const SPAWN_AHEAD: f64 = 5000.0; // m ahead of it to the signal the route ends at (findTerminatingSignal)
const SPAWN_SIGNAL_OVERRUN: f64 = 4.0; // m a signal may stand behind the end of the train and still count
const SPAWN_SEGMENTS: usize = 50; // segments looked at for it
const DEFAULT_RELEASE: f64 = 5.0 / 60.0; // min: ControlCenter.getReleaseTime without an interlocking
const NIGHT_TRIPS_AT_ONCE: usize = 25; // trip ids in one NIGHT_TRIPS, to stay within a packet

fn night_messages(date: i64, keys: &[String]) -> Vec<Data> {
    keys.chunks(NIGHT_TRIPS_AT_ONCE)
        .map(|chunk| {
            let trips: Vec<Data> = chunk.iter().map(|key| Data::new().with("tripKey", key.clone())).collect();
            Data::new().with("tripDay", date).with("trips", trips)
        })
        .collect()
}

impl Traffic {
    // -- day plans -----------------------------------------------------------------------

    /// Load the circulations of yesterday (its last trains run on after midnight), today and
    /// tomorrow, as the game does (ControlCenter._generateTimetables).
    pub fn ensure_days(&mut self) {
        if !self.day_plans {
            return;
        }
        let today = self.clock.day_index();
        for day in today - 1..=today + 1 {
            if !self.loaded_days.contains(&day) {
                self.loaded_days.push(day);
                self.load_day(day);
            }
        }
    }

    fn load_day(&mut self, day: i64) {
        let date = self.clock.date_of_day(day);
        let all = self.data.trips_for(date);
        let mut courses = self.data.course_numbers(&all);
        // the trips of the night the config adds (their course numbers count on their own)
        let night = self.data.night_trips(date);
        courses.extend(self.data.course_numbers(&night));
        let density = self.density;
        let runs = |t: &Arc<Timetable>| t.runs_at_density(density) && !t.real.is_empty();
        let night: Vec<Arc<Timetable>> = night.into_iter().filter(runs).collect();
        self.tell_night(date, &night);
        let has_night = !night.is_empty();
        let trips: Vec<Arc<Timetable>> = all.into_iter().filter(runs).chain(night).collect();
        let mut chains = self.data.circulations(&trips);
        if has_night {
            for chain in &mut chains {
                while chain.last().is_some_and(|t| waits_for_the_morning(t)) {
                    chain.pop();
                }
            }
            chains.retain(|c| !c.is_empty() && !in_the_way(c));
        }
        let places: HashMap<i64, i64> = trips.iter().zip(0..).map(|(t, i)| (t.id, i)).collect();
        self.list_length = self.list_length.max(trips.len() as i64);
        let now = self.clock.minutes;
        let units: Vec<_> = self.data.standing_units_on(date).map(|u| (u.clone(), day)).collect();
        self.units_due.extend(units);
        let (mut added, mut joined) = (0, 0);
        let n_chains = chains.len();
        // the trains of the day before that go on with a trip of this one, by the keys of both
        let mut go_on: HashMap<(String, String), u16> = HashMap::new();
        for train in self.pending.iter().chain(self.trains.values()).filter(|t| t.days.last() == Some(&(day - 1)) && t.trip().is_some()) {
            let last = train.chain.last().unwrap();
            if let Some(next) = self.data.next_day_trip(last) {
                go_on.entry((last.game_key(), next.game_key())).or_insert(train.id);
            }
        }
        for mut chain in chains {
            let before = self.data.day_before_trip(&chain[0]).map(|t| (t.game_key(), chain[0].game_key()));
            if let Some(id) = before.and_then(|keys| go_on.remove(&keys)) {
                self.join(id, chain, day, &places);
                joined += 1;
                continue;
            }
            // started before the server did: drop the trips already over
            while !chain.is_empty() && day as f64 * 1440.0 + chain[0].real_time(chain[0].real.len() - 1) <= now {
                chain.remove(0);
            }
            if chain.is_empty() {
                continue;
            }
            let course = courses.get(&chain[0].id).copied().unwrap_or(0);
            let mut train = self.new_train(chain, day, course);
            train.places = train.chain.iter().map(|t| places[&t.id]).collect();
            self.catch_up(&mut train, if self.started { SPAWN_UNTIL } else { 0.0 });
            self.pending.push(train);
            added += 1;
        }
        self.sort_pending();
        self.log.push(format!(
            "[Traffic] {}: {} trips in {} circulations, {} trains planned, {} run on from the day before",
            crate::dates::iso(date),
            trips.len(),
            n_chains,
            added,
            joined
        ));
    }

    /// Each game has to register the night trips itself: it gets their ids.
    fn tell_night(&mut self, date: i64, night: &[Arc<Timetable>]) {
        if night.is_empty() {
            return;
        }
        let today = self.clock.date_of_day(self.clock.day_index());
        self.night.retain(|(day, _)| *day >= today - 1);
        let keys: Vec<String> = night.iter().map(|t| t.game_key()).collect();
        self.log.push(format!("[Traffic] {}: {} night trips of the coming Saturday", crate::dates::iso(date), keys.len()));
        for data in night_messages(date, &keys) {
            self.emit(msg::NIGHT_TRIPS, data);
        }
        self.night.push((date, keys));
    }

    /// NIGHT_TRIPS of all days loaded, for a client that joins.
    pub fn night_trip_messages(&self) -> Vec<Data> {
        self.night.iter().flat_map(|(date, keys)| night_messages(*date, keys)).collect()
    }

    /// A train of the day before goes on with these trips after midnight.
    fn join(&mut self, id: u16, mut chain: Vec<Arc<Timetable>>, day: i64, places: &HashMap<i64, i64>) {
        let running = self.trains.remove(&id);
        let on_map = running.is_some();
        let Some(mut train) = running.or_else(|| self.pending.iter().position(|t| t.id == id).map(|i| self.pending.swap_remove(i))) else { return };
        let from = train.chain.len();
        // both days have their own copy of the other's trip: link the ones that run
        let (last, first) = (train.chain[from - 1].id, chain[0].id);
        Arc::make_mut(train.chain.last_mut().unwrap()).followup_id = Some(first);
        Arc::make_mut(&mut chain[0]).source_id = Some(last);
        train.places.resize(from, 0);
        train.places.extend(chain.iter().map(|t| places[&t.id]));
        train.days.resize(from, day - 1);
        train.days.extend(std::iter::repeat(day).take(chain.len()));
        train.chain.extend(chain);
        train.ahead_end = false;
        train.ahead_from = f64::MIN;
        if on_map {
            self.notify_depot_tracks(&mut train, from);
            self.trains.insert(id, train);
        } else {
            self.pending.push(train);
        }
    }

    /// Only this train runs, from the given stop (index into the first trip's `real`) on, and no
    /// day plan (signalcheck.rs). `day`: day index its trips count from.
    pub fn run_only(&mut self, chain: Vec<Arc<Timetable>>, day: i64, stop: usize) -> u16 {
        self.day_plans = false;
        let mut train = self.new_train(chain, day, 0);
        train.stop_index = stop;
        let id = train.id;
        self.pending = vec![train];
        id
    }

    /// A train for a chain of trips; not on the map yet.
    pub(super) fn new_train(&mut self, chain: Vec<Arc<Timetable>>, day: i64, course: u16) -> Train {
        let base_composition = self.pick_composition(&chain[0]);
        let composition = self.pick_repaint(&base_composition);
        let comp = self.composition_data(&composition, &base_composition);
        let id = self.next_id;
        self.next_id = self.next_id % 65535 + 1;
        let seed: u64 = self.rng.gen();
        Train {
            id,
            cars: vec![],
            list_turned: false,
            course,
            days: vec![day; chain.len()],
            chain,
            composition,
            base_composition,
            length: comp.0,
            told_length: comp.0,
            formed_at: None,
            arrived_leads: false,
            planned: None,
            changed_with: None,
            standing: None,
            vmax: comp.1,
            rng: StdRng::seed_from_u64(seed),
            trip_index: 0,
            stop_index: 0,
            state: State::Pending,
            front: (0, 0.0),
            trail: vec![],
            rear_leads: false,
            cab_rear_leads: false,
            cab_change_at: 0.0,
            route: vec![],
            target: None,
            vias: vec![],
            speed: 0.0,
            odo: 0.0,
            eoa: 0.0,
            eoa_is_signal: false,
            reserved: vec![],
            locks: vec![],
            sign_limit: None,
            temp_limit: None,
            pending_limits: vec![],
            limits_from: None,
            signal_limit: None,
            depart_at: 0.0,
            exit: None,
            ready_at: 0.0,
            stopped_since: None,
            delay: 0.0,
            leg: None,
            blocked_by: None,
            load: 0.0,
            doors: Doors::Closed,
            closing_until: 0.0,
            door_time: comp.2,
            turning_until: 0.0,
            blocked_since: None,
            platforms: vec![],
            replan_at: 0.0,
            detour_at: 0.0,
            passed_stop: None,
            route_wait: None,
            on_sight_now: false,
            signal_wait: None,
            first_since: None,
            no_way_until: 0.0,
            signal_routes: vec![],
            held: vec![],
            recent_signals: vec![],
            driver: None,
            player: Player::new(0.0, false, false),
            parked: false,
            twin: false,
            next_leg: None,
            preclear_at: None,
            ahead: VecDeque::new(),
            ahead_end: false,
            places: Vec::new(),
            ahead_from: f64::MIN,
            switch_at: None,
            switch_until: f64::MIN,
            stop_odo: 0.0,
            short: 0.0,
            exit_behind: None,
            turn_pending: false,
            departure_offsets: vec![],
            waiting_for: None,
            left: None,
            told_late: Vec::new(),
        }
    }

    /// A train that was removed because it was stuck comes back for the first of its runs that it
    /// can still start on time; the runs until then are left out. Without that the line would be
    /// a train short until the next day.
    ///
    /// The index of that run in its chain; None if it doesn't come back.
    fn bring_back(&mut self, stuck: &Train) -> Option<usize> {
        if !self.day_plans {
            return None;
        }
        let now = self.clock.minutes;
        let on_time = |i: &usize| {
            let trip = &stuck.chain[*i];
            !trip.real.is_empty() && stuck.stop_departure(StopKey { trip: *i, real: 0 }) >= now + SPAWN_FROM
        };
        let mut left = (stuck.trip_index + 1..stuck.chain.len()).filter(on_time);
        // where passengers get on: a run between two of them starts at a platform others need
        let next = left.clone().find(|&i| !stuck.chain[i].is_service_run && !stuck.chain[i].is_parking).or_else(|| left.next())?;
        let mut train = self.new_train(stuck.chain[next..].to_vec(), stuck.day_of(next), stuck.course);
        train.days = (next..stuck.chain.len()).map(|i| stuck.day_of(i)).collect();
        train.places = stuck.places.get(next..).map_or(vec![], <[i64]>::to_vec);
        train.composition.clone_from(&stuck.composition);
        train.base_composition.clone_from(&stuck.base_composition);
        (train.length, train.vmax, train.door_time) = (stuck.length, stuck.vmax, stuck.door_time);
        self.log.push(format!("{}: train {} comes back as train {} for {}, in {:.0} min", self.clock, stuck.id, train.id, train.describe(), Self::spawn_minute(&train) - now));
        self.pending.push(train);
        self.sort_pending();
        Some(next)
    }

    fn spawn_minute(train: &Train) -> f64 {
        train.stop_departure(train.stop_key()) - SPAWN_FROM
    }

    /// The trains that are due, in the order the game comes to them: it goes through its list of
    /// trips again and again (ControlCenter.dispatchTrainsAsync), 20 trips a frame, so where it
    /// is when they come due is chance.
    fn in_list_order(&mut self, due: &mut [Train]) {
        if due.len() < 2 {
            return;
        }
        let trips: i64 = self.list_length.max(1) * 3; // the day before, this one and the next
        let from = self.rng.gen_range(0..trips);
        due.sort_by_key(|t| (t.day() * self.list_length + t.places.get(t.trip_index).copied().unwrap_or(0) - from).rem_euclid(trips));
    }

    fn sort_pending(&mut self) {
        self.pending.sort_by(|a, b| Self::spawn_minute(a).total_cmp(&Self::spawn_minute(b)));
    }

    /// The trains under way when the world starts: at the next stop they leave within 8 min,
    /// the next to leave first, and all parked ones (ControlCenter.onScenarioStartedAsync).
    /// Those without room get their turn as usual.
    fn spawn_at_start(&mut self, now: f64) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_by(|a, b| Self::spawn_minute(a).total_cmp(&Self::spawn_minute(b)));
        for mut train in pending {
            let until = train.stop_departure(train.stop_key()) - now;
            let trip = train.trip().unwrap();
            let parked = trip.is_parking && train.stop_index == 0 && until > 0.0 && train.day() as f64 * 1440.0 + trip.first_arrival() <= now;
            let ends_here = train.trip_index + 1 >= train.chain.len() && trip.is_last(train.stop_index);
            if (parked || ((0.0..SPAWN_AT_START).contains(&until) && !ends_here)) && !self.already_runs(&train) {
                match self.try_spawn(train) {
                    Err(Some(t)) => train = t,
                    _ => continue,
                }
            }
            self.catch_up(&mut train, SPAWN_UNTIL);
            self.pending.push(train);
        }
        self.sort_pending();
    }

    pub(super) fn spawn_due(&mut self, now: f64) {
        if !std::mem::replace(&mut self.started, true) {
            self.spawn_at_start(now);
        }
        self.place_units(now);
        let (mut due, mut keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending).into_iter().partition(|t| Self::spawn_minute(t) <= now);
        self.in_list_order(&mut due);
        for mut train in due {
            let t0 = Self::spawn_minute(&train);
            // the game places no train at the end of its last trip, except parked ones
            let ends_here = train.trip_index + 1 >= train.chain.len() && train.trip().is_some_and(|t| !t.is_parking && t.is_last(train.stop_index));
            if ends_here {
                continue;
            }
            if now > t0 + SPAWN_FROM - SPAWN_UNTIL {
                // no room in time: once the departure is over, the next stop's turn
                // (ControlCenter.dispatchTrainsAsync, Timetable.getIsEnRoute)
                if now < t0 + SPAWN_FROM || self.spawn_further_on(&mut train) {
                    keep.push(train);
                }
                continue;
            }
            if self.already_runs(&train) {
                train.twin = true;
                keep.push(train);
                continue;
            }
            train.twin = false;
            match self.try_spawn(train) {
                Ok(()) => {}
                Err(Some(t)) => keep.push(t),
                Err(None) => {}
            }
        }
        self.pending = keep;
        self.sort_pending();
    }

    /// Is the trip, or one of up to four before or after it, under way with another train
    /// (ControlCenter.hasAlreadySpawnedTrain)? The game tells trips apart by their first and
    /// last station and time, so of two equal ones only one runs.
    fn already_runs(&self, train: &Train) -> bool {
        let Some(trip) = train.trip() else { return false };
        // with their days: the links go over midnight
        let link = |t: &Timetable, day: i64, on: bool| {
            let next = self.data.timetables.get(&if on { t.followup_id } else { t.source_id }?)?;
            Some((next, if on { day + t.days_until(next) } else { day - next.days_until(t) }))
        };
        let linked = |on: bool| std::iter::successors(Some((trip, train.day())), move |&(t, day)| link(t, day, on)).take(5).map(|(t, day)| (day, t.game_key()));
        let mut keys: HashSet<(i64, String)> = linked(false).chain(linked(true)).collect();
        keys.extend((train.trip_index..train.chain.len()).take(5).map(|i| (train.day_of(i), train.chain[i].game_key())));
        self.trains.values().any(|o| o.trip().is_some_and(|t| keys.contains(&(o.day(), t.game_key()))))
    }

    /// Its stop's departure passed without room for the train: it may appear at the next stop,
    /// at a trip's last one only if another trip follows. False: none left.
    fn spawn_further_on(&mut self, train: &mut Train) -> bool {
        train.stop_index += 1;
        let more = train.trip_index + 1 < train.chain.len();
        if train.trip().is_some_and(|t| train.stop_index < t.real.len() && (more || !t.is_last(train.stop_index))) {
            self.stats.spawn_moved += !train.twin as u64;
            return true;
        }
        self.skip_trip(train)
    }

    /// The first trip could not start: try the next trip of the chain. False when none is left.
    fn skip_trip(&mut self, train: &mut Train) -> bool {
        if train.twin {
            self.stats.spawn_twins += 1;
        } else {
            self.stats.spawn_skipped += 1;
            self.problems.push(format!("{}: could not place {}, skipped", self.clock, train.describe()));
            self.cancel_runs(train, StopKey { trip: train.trip_index, real: 0 }, train.trip_index + 1);
        }
        train.trip_index += 1;
        train.stop_index = 0;
        let Some(trip) = train.trip().cloned() else { return false };
        // a trip for longer or shorter trains, which it would have coupled or split for (formation.rs)
        if !trip.compositions.is_empty() && !trip.compositions.iter().any(|(name, weight)| *weight > 0.0 && *name == train.base_composition) {
            self.pick_with_numbers(train);
        }
        self.catch_up(train, SPAWN_UNTIL);
        true
    }

    /// A trip already under way (server start, skipped predecessor): appear at its next stop.
    /// `ahead`: minutes there must be left until its departure.
    fn catch_up(&self, train: &mut Train, ahead: f64) {
        let limit = self.clock.minutes + ahead;
        let n = train.n_real();
        while train.stop_index + 1 < n && train.stop_departure(train.stop_key()) < limit {
            train.stop_index += 1;
        }
    }

    pub(super) fn spec_of(&self, train: &Train, key: StopKey) -> StopSpec {
        let s = train.stop_at(key);
        StopSpec { station: s.station.clone(), platform: s.platform.clone(), alts: s.alt_platforms.clone(), any_platform: false, via: self.router.segments_of(&s.via), direction: None, key }
    }

    /// The platform direction (1 or 2) a trip arrives in at each of its stops
    /// (Timetable.getInitialDirection): the direction of the first stop from which the second
    /// is nearer (Station.getDirectionForSpawning), unless the map gives one, then the same
    /// until a stop where the train changes ends. None where the game's rule has no answer
    /// (no way to the second stop, not on the map).
    pub fn stop_directions(&self, trip: &Timetable) -> Option<Vec<usize>> {
        let first = trip.stops.first()?;
        let mut last = match trip.stops.get(1) {
            None => first.direction?,
            Some(second) => {
                // both platforms' aim points of the same direction, whatever the train's length
                let length = |direction| {
                    let from = self.router.stop_position(&first.station, first.platform.as_deref()?, direction, None)?;
                    let to = self.router.stop_position(&second.station, second.platform.as_deref()?, direction, None)?;
                    self.router.path(from, to).map(|(length, _)| length)
                };
                let direction = match (length(1), length(2)) {
                    (Some(one), Some(two)) => if one < two { 1 } else { 2 },
                    (Some(_), None) => 1,
                    (None, Some(_)) => 2,
                    (None, None) => first.direction.map(|d| if first.turn_around { 3 - d } else { d })?,
                };
                // the way out of the first stop; the train came in the other way if it turns there
                if first.turn_around { 3 - direction } else { direction }
            }
        };
        let mut out = Vec::with_capacity(trip.stops.len());
        for stop in &trip.stops {
            last = stop.direction.unwrap_or(last);
            out.push(last);
            if stop.turn_around {
                last = 3 - last;
            }
        }
        Some(out)
    }

    /// The platform directions a train appears with at its current stop: the way it came in
    /// (Timetable.getFirstArrivalDirection: also by the trips before, while they are at the same
    /// platform) and the way round of this stop (Timetable.getDirectionForStop).
    fn spawn_directions(&self, train: &Train) -> Option<(usize, usize)> {
        let mut trip = train.trip()?.clone();
        let mut index = *trip.real.get(train.stop_index)?;
        let mut directions = self.stop_directions(&trip)?;
        let current = directions[index];
        let mut arrived = current;
        let here = (trip.stops[index].station.clone(), trip.stops[index].platform.clone());
        for _ in 0..100 {
            if index == 0 {
                let Some(source) = trip.source_id.and_then(|id| self.data.timetables.get(&id)).cloned() else { break };
                let Some(before) = self.stop_directions(&source) else { break };
                (trip, directions) = (source, before);
                index = trip.stops.len();
            }
            index -= 1;
            let stop = &trip.stops[index];
            if (&stop.station, &stop.platform) != (&here.0, &here.1) {
                break;
            }
            arrived = directions[index];
        }
        Some((arrived, current))
    }

    /// Can the game lock the platform's route for a new train (_spawn_lockPlatformRoute): from the
    /// signal behind it (or its place, without one in range) to the next one ahead where a route
    /// can end, where the switches lead now? Without one ahead it does not appear. On track
    /// without routes only its place counts.
    fn platform_route_free(&self, id: u16, pos: Pos, trail: &[SegId], length: f64, place: &[Piece], occupancy: &Occupancy) -> bool {
        let mut pieces = place.to_vec();
        if !self.is_independent(pos) {
            let tail = self.router.tail_of(pos, trail, length);
            let rear = tail.last().and_then(|&(seg, lo, _)| Some((self.router.reverse(seg)?, self.router.length(seg) - lo)));
            pieces.extend(rear.and_then(|rear| self.way_to_end_signal(rear, SPAWN_BEHIND)).unwrap_or_default());
            let Some(ahead) = self.way_to_end_signal(pos, SPAWN_AHEAD) else { return false };
            pieces.extend(ahead);
        }
        !taken(&pieces, occupancy, id) && !self.held_by_others(&pieces, id, &[]) && self.lock_conflict(id, &pieces, &[]).is_none()
    }

    /// The track to the next signal where a route can end, where the switches lead now
    /// (ControlCenter.findTerminatingSignal).
    fn way_to_end_signal(&self, from: Pos, range: f64) -> Option<Vec<Piece>> {
        let (mut seg, mut lo) = (from.0, (from.1 - SPAWN_SIGNAL_OVERRUN).max(0.0));
        let mut left = range + from.1 - lo;
        let mut pieces = Vec::new();
        for _ in 0..SPAWN_SEGMENTS {
            let ends = self.layout.end_signals.get(&seg).map_or(&[][..], |v| v.as_slice());
            if let Some(&d) = ends.iter().find(|&&d| d >= lo) {
                pieces.push(self.router.canonical_piece(seg, lo, d));
                return (d - lo <= left).then_some(pieces);
            }
            let length = self.router.length(seg);
            pieces.push(self.router.canonical_piece(seg, lo, length));
            left -= length - lo;
            if left < 0.0 {
                return None;
            }
            (seg, lo) = (self.switches.next(seg)?, 0.0);
        }
        None
    }

    /// Ok: spawned; Err(Some): keep waiting; Err(None): dropped.
    pub(super) fn try_spawn(&mut self, mut train: Train) -> Result<(), Option<Train>> {
        if !self.has_numbers_for(&train.composition, &train.base_composition) && !self.pick_with_numbers(&mut train) {
            return Err(Some(train)); // until another train is gone
        }
        let key = train.stop_key();
        let first = self.spec_of(&train, key);
        // the game: only the way round the train came in, on the timetable's platform, then the
        // alternatives (ControlCenter._spawnTrainForTimetableAsync)
        let directions = self.spawn_directions(&train);
        let mut options: Vec<(f64, bool, String, usize, Pos)> = Vec::new();
        if let Some((arrived, _)) = directions {
            for (i, platform) in first.platforms().into_iter().enumerate() {
                if let Some(pos) = self.router.stop_position(&first.station, &platform, arrived, Some(train.length)) {
                    options.push((i as f64, i > 0, platform, arrived, pos));
                }
            }
        } else {
            // no direction by the game's rule (its data is not complete): the shortest way on
            for (platform, direction, pos) in self.router.stop_candidates(&first.station, &first.platforms(), Some(train.length)) {
                let mut cost = 0.0;
                if train.stop_index + 1 < train.n_real() {
                    let next = self.spec_of(&train, StopKey { trip: key.trip, real: key.real + 1 });
                    let mut best: Option<f64> = None;
                    for (_p, _d, npos) in self.router.stop_candidates(&next.station, &next.platforms(), Some(train.length)) {
                        if let Some((len, _)) = self.router.path(pos, npos) {
                            if best.is_none_or(|b| len < b) {
                                best = Some(len);
                            }
                        }
                    }
                    cost = best.unwrap_or(1e9);
                }
                let alt = Some(&platform) != first.platform.as_ref();
                options.push((cost, alt, platform, direction, pos));
            }
        }
        if options.is_empty() {
            self.stats.unroutable += 1;
            self.problems.push(format!(
                "{}: {}: first stop {}/{} not on the map",
                self.clock,
                train.describe(),
                first.station,
                first.platform.as_deref().unwrap_or("?")
            ));
            return if self.skip_trip(&mut train) { Err(Some(train)) } else { Err(None) };
        }
        options.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(&b.3))
                .then(a.4 .0.cmp(&b.4 .0))
                .then(a.4 .1.total_cmp(&b.4 .1))
        });
        let occupancy = self.occupancy(None);
        for (_cost, _alt, platform, direction, pos) in options {
            let trail = self.router.trail_behind(pos, train.length);
            let pieces: Vec<Piece> = self
                .router
                .tail_of(pos, &trail, train.length)
                .into_iter()
                .map(|(s, lo, hi)| self.router.canonical_piece(s, lo, hi))
                .collect();
            if conflicts(&pieces, &occupancy, None).is_some() || !self.platform_route_free(train.id, pos, &trail, train.length, &pieces, &occupancy) {
                continue;
            }
            train.front = pos;
            train.trail = trail;
            train.rear_leads = direction == 2;
            train.route = vec![pos.0];
            train.leg = Some(Leg { segments: Arc::new(vec![pos.0]), length: 0.0, stop: key, reverse_first: false, platform, direction, vias: vec![], stranded: false });
            train.target = Some(0.0);
            train.formed_at = Some(key); // it appears with the length it has to have
            train.state = State::Dwell;
            train.speed = 0.0;
            train.odo = 0.0;
            train.eoa = 0.0;
            let now = self.clock.minutes;
            train.ready_at = now;
            train.depart_at = train.stop_departure(key);
            train.stopped_since = Some(now);
            self.schedule_preclear(&mut train);
            // the trip before it ended here the other way round: appears turned already
            if directions.is_some_and(|(arrived, current)| arrived != current) {
                self.reverse(&mut train);
            }
            if train.stop().is_some_and(|s| s.turn_around) && train.stop_index + 1 < train.n_real() {
                train.turn_pending = self.needs_turn(&train); // changes ends at this stop, as after arriving
            } else {
                self.turn_at_stop(&mut train, now); // appears the right way round
                (train.turning_until, train.ready_at) = (0.0, now);
            }
            train.cab_rear_leads = train.rear_leads;
            (train.list_turned, train.told_length) = (false, train.length);
            if train.stop_index > 0 && train.carries_on() {
                // appears under way (server start): people on board
                train.load = self.boarding(&mut train) * 1.5;
            }
            self.stats.spawned += 1;
            train.cars = self.draw_cars(&train.composition, &train.base_composition);
            let m = self.spawn_message(&train);
            self.emit(msg::TRAIN_SPAWN, m);
            self.notify_depot_tracks(&mut train, 0);
            if train.boards_at_stop() {
                self.open_doors(&mut train, false);
            } else {
                self.notify_stop(&train); // no doors, but it stands there: parked trains are dark
            }
            self.trains.insert(train.id, train);
            return Ok(());
        }
        Err(Some(train))
    }

    /// Takes a train off the map as if it were stuck: it comes back for a later run (the
    /// console's `remove`). What it was, or why not.
    pub fn remove_by_hand(&mut self, id: u16) -> Result<String, String> {
        match self.trains.get(&id) {
            None => return Err(format!("No train {id} on the map (see trains)")),
            Some(t) if t.driver.is_some() => return Err(format!("A player drives train {id}")),
            Some(_) => {}
        }
        let mut train = self.trains.remove(&id).unwrap();
        self.remove(&mut train, RemoveReason::Stuck);
        Ok(train.describe())
    }

    pub(super) fn remove(&mut self, train: &mut Train, reason: RemoveReason) {
        // its routes stay locked for their release time, as in the game
        let now = self.clock.minutes;
        let release = train.held.last().map_or(DEFAULT_RELEASE, |h| h.release);
        let pieces = self.train_pieces(train);
        for mut h in std::mem::take(&mut train.held) {
            h.left_at.get_or_insert(now);
            if self.still_held(&h) {
                self.gone.push(h);
            }
        }
        self.gone.push(Held { pieces, locks: train.locks.iter().map(|l| l.0).collect(), signal_odo: 0.0, end_odo: 0.0, release, left_at: Some(now), turned: false });
        train.state = State::Done;
        train.reserved.clear();
        train.locks.clear();
        match reason {
            RemoveReason::Finished => self.stats.finished += !train.is_unit() as u64,
            RemoveReason::Stuck => {
                self.stats.removed_stuck += 1;
                let other = train.blocked_by.and_then(|b| self.trains.get(&b));
                let place = train
                    .leg
                    .as_ref()
                    .map(|l| format!("{}/{}", train.stop_at(l.stop).station, l.platform))
                    .unwrap_or_else(|| "?".into());
                let blocker = match other {
                    Some(o) => format!(
                        "{} ({}, {}, seg {}, blocked by {})",
                        o.id,
                        o.describe(),
                        format!("{:?}", o.state).to_lowercase(),
                        o.front.0,
                        o.blocked_by.map_or("None".into(), |b| b.to_string())
                    ),
                    None => train.blocked_by.map_or("None".into(), |b| b.to_string()),
                };
                self.problems.push(format!(
                    "{}: removed stuck train {} ({}) at seg {} {:.0} m, to {} {} m, EOA {:.0} m, blocked by {}",
                    self.clock,
                    train.id,
                    train.describe(),
                    train.front.0,
                    train.front.1,
                    place,
                    train.target.map(|t| format!("{t:.0}")).unwrap_or_else(|| "None".into()),
                    train.eoa - train.odo,
                    blocker
                ));
            }
        }
        self.emit(msg::TRAIN_REMOVE, Data::new().with("trainId", train.id).with("reason", reason as i64));
        self.tell_unit_taken(train);
        self.tell_unit_left(train);
        if reason == RemoveReason::Stuck {
            let back = self.bring_back(train).unwrap_or(train.chain.len());
            self.cancel_runs(train, train.stop_key(), back);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::testing::{berlin, city};

    /// Trains appear as the game spawns them: where a train stops that came in the game's
    /// direction, never the other way round, with the car order that direction gives.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_appear_the_right_way_round() {
        let Some(mut tr) = berlin(4.0 * 60.0 + 30.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut seen: HashSet<u16> = HashSet::new();
        let mut count = [0, 0];
        // where the end with the first car is, and whether it leads
        let mut ends: HashMap<u16, ([f64; 2], bool)> = HashMap::new();
        let mut turned = 0;
        for _ in 0..(90 * 60) {
            tr.clock.advance(1.0);
            tr.update(1.0);
            // a train is never turned round on the spot: its first car stays where it is, also
            // when the train changes ends
            for t in tr.trains.values() {
                let tail = *tr.router.tail_of(t.front, &t.trail, t.length).last().unwrap();
                let (segment, distance) = if t.rear_leads { (tail.0, tail.1) } else { t.front };
                let Some(at) = tr.map.position(segment, distance) else { continue };
                if let Some((before, led)) = ends.insert(t.id, (at, t.rear_leads)) {
                    let moved = (at[0] - before[0]).hypot(at[1] - before[1]);
                    assert!(moved < 25.0, "train {} ({}): its first car jumped {moved:.0} m", t.id, t.describe());
                    turned += (led != t.rear_leads) as usize;
                }
            }
            for t in tr.trains.values().filter(|t| t.trip().is_some()) {
                if !seen.insert(t.id) || t.state != State::Dwell || t.odo > 0.0 {
                    continue;
                }
                let (arrived, current) = tr.spawn_directions(t).expect("a direction");
                // as the clients see it: one that turns here is routed the other way already
                assert_eq!(t.cab_rear_leads, current == 2, "train {}", t.id);
                let stop = t.stop().unwrap();
                let leg = t.leg.as_ref().unwrap();
                assert_eq!(leg.direction, arrived, "train {}", t.id);
                let at = tr.router.stop_position(&stop.station, &leg.platform, arrived, Some(t.length)).unwrap();
                if arrived == current && t.stop_index + 1 < t.n_real() {
                    let front = if t.cab_rear_leads == t.rear_leads { t.front } else { tr.rear_end(t).unwrap() };
                    assert!(front.0 == at.0 && (front.1 - at.1).abs() < 0.01, "train {} at its stop point", t.id);
                }
                count[t.cab_rear_leads as usize] += 1;
            }
        }
        println!("appeared: {count:?}, {turned} turned");
        assert!(turned > 10, "{turned}");
        assert!(count[0] > 20 && count[1] > 20, "{count:?}");
    }

    /// A train stuck behind another one is removed, and comes back for its next run that it can start
    /// on time: the line has as many trains as before.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn stuck_trains_come_back() {
        let Some(mut tr) = city("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 15.5 * 60.0) else {
            println!("SKIP: no Gesamt data");
            return;
        };
        let step = |tr: &mut Traffic| {
            tr.clock.advance(1.0);
            tr.update(1.0);
            assert!(tr.check_overlaps().is_empty());
        };
        for _ in 0..(30 * 60) {
            step(&mut tr);
        }
        let trains = tr.trains.len();
        // one stands at a stop under way until those behind it are stuck
        while !tr.trains.values().any(|t| t.stands_open() && t.stop_index == 8) {
            step(&mut tr);
        }
        let now = tr.clock.minutes;
        let first = tr.trains.values_mut().find(|t| t.stands_open() && t.stop_index == 8).unwrap();
        first.ready_at = now + 25.0;
        let mut known: HashMap<u16, (Vec<i64>, u16, String)> = HashMap::new();
        while tr.stats.removed_stuck == 0 {
            known = tr.trains.values().map(|t| (t.id, (t.chain[t.trip_index..].iter().map(|c| c.id).collect(), t.course, t.composition.clone()))).collect();
            step(&mut tr);
            assert!(tr.clock.minutes < now + 30.0, "no train was stuck");
        }
        let removed = tr.clock.minutes;
        let gone = known.keys().copied().find(|id| !tr.trains.contains_key(id)).unwrap();
        let (trips, course, composition) = &known[&gone];
        let back = tr.pending.iter().find(|t| t.course == *course && trips.contains(&t.chain[0].id)).expect("it comes back");
        let (id, due) = (back.id, back.stop_departure(back.stop_key()));
        assert_eq!(&back.composition, composition);
        assert!(id != gone && back.stop_index == 0 && !back.chain[0].is_service_run && due >= removed + SPAWN_FROM);
        assert!(trips.ends_with(&back.chain.iter().map(|c| c.id).collect::<Vec<_>>()), "its own later runs");
        assert!(back.days.len() == back.chain.len() && back.places.len() == back.chain.len());
        while !tr.trains.get(&id).is_some_and(|t| t.state == State::Running) {
            step(&mut tr);
            assert!(tr.clock.minutes < due + 5.0, "it is not there");
        }
        println!("removed {:.0} min, back {:.0} min after the other one stopped", removed - now, due - now);
        assert!(tr.trains[&id].delay < 2.0, "{:.1} min late", tr.trains[&id].delay);
        assert!(tr.trains.len() >= trains, "{} trains, {trains} before", tr.trains.len());
        assert_eq!(tr.stats.removed_stuck, 1);
    }

    /// The game's trains go on with their next trip over midnight, and a server started after
    /// midnight has the last trains of the day before (ControlCenter._generateTimetables).
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_run_on_over_midnight() {
        for (name, at_night) in [("Berlin", 25), ("Hamburg", 7), ("mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil", 10)] {
            let Some(mut tr) = city(name, 23.75 * 60.0) else {
                println!("SKIP: no data of {name}");
                continue;
            };
            tr.clock.advance(0.5);
            tr.update(0.5);
            let mut joined = 0;
            for t in tr.pending.iter().chain(tr.trains.values()) {
                assert!(t.days.len() == t.chain.len() && t.places.len() == t.chain.len());
                for i in 1..t.chain.len() {
                    let (before, next) = (&t.chain[i - 1], &t.chain[i]);
                    let ends = t.stop_arrival(StopKey { trip: i - 1, real: before.real.len() - 1 });
                    assert!(t.stop_departure(StopKey { trip: i, real: 0 }) >= ends, "{name}: {}", t.describe());
                    assert_eq!((before.followup_id, next.source_id), (Some(next.id), Some(before.id)));
                    joined += (t.days[i] > t.days[i - 1]) as usize;
                }
            }
            println!("{name}: {joined} trains go on over midnight");
            assert!(joined > 0 || name.starts_with("mods"), "{name}");
            // it is the same train before and after
            let mut before: HashSet<u16> = HashSet::new();
            let mut went_on = 0;
            for _ in 0..(35 * 60) {
                tr.clock.advance(1.0);
                tr.update(1.0);
                before.extend(tr.trains.values().filter(|t| t.day() == 0).map(|t| t.id));
                went_on += tr.trains.values().filter(|t| t.day() == 1 && before.remove(&t.id)).count();
            }
            println!("{name}: {went_on} did by {}", tr.clock);
            assert!(went_on > 0 || name.starts_with("mods"), "{name}");
            // at the same time the next night, started just then
            let mut tr = city(name, 20.0).unwrap();
            tr.clock.advance(0.5);
            tr.update(0.5);
            let of_yesterday = tr.trains.values().filter(|t| t.day() == -1).count();
            println!("{name}: {} trains at {}, {of_yesterday} of the day before", tr.trains.len(), tr.clock);
            assert!(tr.trains.len() >= at_night && of_yesterday > 0, "{name}");
        }
    }

    /// Of two trains due at the same time the game mostly takes the one first in its list, but it
    /// may be anywhere in the list just then.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_due_together_appear_in_the_order_of_the_list() {
        let Some(mut tr) = berlin(7.0 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        tr.ensure_days();
        tr.list_length = 1000;
        let mut first = |places: [i64; 2]| {
            let mut count = 0;
            for _ in 0..1000 {
                let mut due: Vec<Train> = tr.pending.drain(..2).collect();
                for (t, place) in due.iter_mut().zip(places) {
                    (t.days, t.trip_index, t.places) = (vec![0], 0, vec![place]);
                }
                tr.in_list_order(&mut due);
                count += (due[0].places[0] == places[0]) as i32;
                tr.pending.splice(0..0, due);
            }
            count
        };
        assert!(first([10, 11]) > 980);
        assert!(first([11, 10]) < 20);
        assert!((600..730).contains(&first([0, 999]))); // a third of the list lies between them
    }

    /// Trains appear 1.5 to 0.5 min before the departure from the stop they appear at (when the
    /// world starts up to 8 min before, parked ones at any time), and never twice for the same trip.
    #[test]
    #[cfg_attr(no_map_data, ignore = "needs the map files in data/")]
    fn trains_appear_in_the_window_of_the_game() {
        let Some(mut tr) = berlin(21.75 * 60.0) else {
            println!("SKIP: no Berlin data");
            return;
        };
        let mut known = HashSet::new();
        let (mut parked, mut early) = (0, 0);
        for step in 0..(45 * 60 * 2) {
            tr.clock.advance(0.5);
            tr.update(0.5);
            let now = tr.clock.minutes;
            for t in tr.trains.values() {
                if known.insert(t.id) {
                    let before = t.depart_at - now;
                    let trip = t.trip().unwrap();
                    if step == 0 && (trip.is_parking || (t.trip_index > 0 && t.stop_index == 0)) {
                        parked += trip.is_parking as usize; // or at a terminus, where its next trip started at once
                        continue;
                    }
                    let window = if step == 0 { -0.01..=SPAWN_AT_START } else { SPAWN_UNTIL - 0.01..=SPAWN_FROM + 0.01 };
                    assert!(window.contains(&before), "train {} {before:.2} min before", t.id);
                    early += (before > SPAWN_FROM + 0.01) as usize;
                }
            }
            let mut trips = HashSet::new();
            for t in tr.trains.values() {
                assert!(trips.insert((t.day(), t.trip().unwrap().game_key())), "{} runs twice", t.describe());
            }
        }
        assert!(known.len() > 40 && parked > 0 && early > 0, "{} {parked} {early}", known.len());
    }
}
