//! Paths on the directed track graph of a map export (mapdata::MapData).
//!
//! A position is (segment, distance) on a directed segment: the train's front, looking in
//! the segment's direction. Platform stop points come from the export: a platform's aim
//! point for direction 1 (along the platform's segments) or 2 (against them).

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use crate::gamedata::Waypoint;
use crate::mapdata::{MapData, SegId};

/// metres; nothing on a map needs a longer path between two stops
pub const MAX_SEARCH: f64 = 30000.0;

/// m: a stop point just past a signal is one before it (the game's aim points are)
const AT_SIGNAL: f64 = 1.5;

pub type Pos = (SegId, f64);
/// (length, segments with the start segment first)
pub type Path = Option<(f64, Arc<Vec<SegId>>)>;
/// (segment, lo, hi)
pub type Piece = (SegId, f64, f64);

#[derive(PartialEq)]
struct HeapItem(f64, SegId);
impl Eq for HeapItem {}
impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapItem {
    // min-heap on (cost, segment), as Python's heapq on tuples
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0).then_with(|| other.1.cmp(&self.1))
    }
}

fn round1(x: f64) -> i64 {
    (x * 10.0).round() as i64
}

pub struct Router {
    pub map: Arc<MapData>,
    paths: RefCell<HashMap<(SegId, i64, SegId, i64), Path>>,
    oriented: RefCell<HashMap<(SegId, i64, SegId, i64), Pos>>,
    /// signals where routes only end, by directed segment
    dead_ends: HashMap<SegId, Vec<f64>>,
    /// the track at each waypoint asked for
    waypoints: RefCell<Vec<(Waypoint, Option<SegId>)>>,
}

impl Router {
    pub fn new(map: Arc<MapData>) -> Self {
        let mut dead_ends: HashMap<SegId, Vec<f64>> = HashMap::new();
        for s in map.signals.iter().filter(|s| s.is_dead_end()) {
            if let Some(seg) = s.segment {
                dead_ends.entry(seg).or_default().push(s.distance);
            }
        }
        Self {
            map,
            dead_ends,
            paths: RefCell::new(HashMap::new()),
            oriented: RefCell::new(HashMap::new()),
            waypoints: RefCell::new(Vec::new()),
        }
    }

    pub fn length(&self, seg: SegId) -> f64 {
        self.map.segments.get(&seg).map(|s| s.length).unwrap_or(0.0)
    }

    pub fn reverse(&self, seg: SegId) -> Option<SegId> {
        self.map.segments.get(&seg).and_then(|s| s.reverse)
    }

    /// (physical segment id, position on it) for interval bookkeeping.
    pub fn canonical(&self, seg: SegId, dist: f64) -> (SegId, f64) {
        match self.map.segments.get(&seg) {
            Some(s) => match s.reverse {
                Some(r) if seg > r => (r, s.length - dist),
                _ => (seg, dist),
            },
            None => (seg, dist),
        }
    }

    /// A piece [lo, hi] of a directed segment as (physical segment, lo, hi).
    pub fn canonical_piece(&self, seg: SegId, lo: f64, hi: f64) -> Piece {
        let (cseg, a) = self.canonical(seg, lo);
        let (_, b) = self.canonical(seg, hi);
        (cseg, a.min(b), a.max(b))
    }

    /// Where a train of `length` metres stops at a platform for direction 1 or 2 (the aim
    /// point without a length), or None if not on the map.
    pub fn stop_position(&self, station: &str, platform: &str, direction: usize, length: Option<f64>) -> Option<Pos> {
        let st = self.map.stations.get(station)?;
        let p = st.platform(platform)?;
        let mut pos = p.stop_point(direction, length)?;
        if !self.map.segments.contains_key(&pos.0) {
            return None;
        }
        if let Some(aim) = p.stop_point(direction, None) {
            if pos != aim {
                pos = self.oriented(pos, aim);
            }
        }
        Some(pos)
    }

    /// A stop board's position in the direction of travel: the game finds its segment by
    /// the board's facing, which may be the opposite direction. The one connected to the
    /// aim point (before or after it) counts; neither: the aim point.
    fn oriented(&self, pos: Pos, aim: Pos) -> Pos {
        let key = (pos.0, round1(pos.1), aim.0, round1(aim.1));
        if let Some(r) = self.oriented.borrow().get(&key) {
            return *r;
        }
        let mut result = aim;
        let flipped = self
            .reverse(pos.0)
            .filter(|r| self.map.segments.contains_key(r))
            .map(|r| (r, self.length(pos.0) - pos.1));
        for cand in [Some(pos), flipped].into_iter().flatten() {
            if (cand.0 == aim.0 && cand.1 >= 0.0) || self.path(cand, aim).is_some() || self.path(aim, cand).is_some() {
                result = cand;
                break;
            }
        }
        self.oriented.borrow_mut().insert(key, result);
        result
    }

    /// (platform, direction, position) for a stop: its platforms in order, each in both
    /// directions, for a train of `length` metres.
    pub fn stop_candidates(&self, station: &str, platforms: &[String], length: Option<f64>) -> Vec<(String, usize, Pos)> {
        let mut out = Vec::new();
        for platform in platforms {
            for direction in [1, 2] {
                if let Some(pos) = self.stop_position(station, platform, direction, length) {
                    out.push((platform.clone(), direction, pos));
                }
            }
        }
        out
    }

    /// Shortest forward path from position src to position dst: (length, segments) with the
    /// src segment first, or None. Past a signal where routes only end if there is no other: the
    /// game looks for a way along the signals first (ControlCenterTrip._createRouteSectionsInternal).
    pub fn path(&self, src: Pos, dst: Pos) -> Path {
        let key = (src.0, round1(src.1), dst.0, round1(dst.1));
        if let Some(r) = self.paths.borrow().get(&key) {
            return r.clone();
        }
        let result = self.search(src, dst, true).or_else(|| self.search(src, dst, false));
        self.paths.borrow_mut().insert(key, result.clone());
        result
    }

    /// The way over the track of a stop's waypoints (ControlCenterTrip.runPathfindingWithVias):
    /// the shortest one from each to the next. Without such a way, as from behind a waypoint,
    /// the shortest to the stop.
    pub fn path_over(&self, src: Pos, dst: Pos, via: &[SegId]) -> Path {
        if via.is_empty() {
            return self.path(src, dst);
        }
        self.path_over_all(src, dst, via).or_else(|| self.path(src, dst))
    }

    fn path_over_all(&self, src: Pos, dst: Pos, via: &[SegId]) -> Path {
        let (mut length, mut segments, mut at) = (0.0, vec![src.0], src);
        for target in via.iter().map(|&seg| (seg, 0.0)).chain([dst]) {
            if target.0 == at.0 && target.1 <= at.1 && target != dst {
                continue; // on that track already
            }
            let (way, segs) = self.path(at, target)?;
            length += way;
            segments.extend_from_slice(&segs[1..]);
            at = target;
        }
        let mut seen = HashSet::new();
        segments.iter().all(|s| seen.insert(*s)).then(|| (length, Arc::new(segments)))
    }

    /// The track at waypoints; none if one of them is off the track (the game then takes the
    /// way without them).
    pub fn segments_of(&self, waypoints: &[Waypoint]) -> Vec<SegId> {
        waypoints.iter().map(|w| self.segment_of(w)).collect::<Option<_>>().unwrap_or_default()
    }

    fn segment_of(&self, waypoint: &Waypoint) -> Option<SegId> {
        if let Some((_, seg)) = self.waypoints.borrow().iter().find(|(w, _)| w == waypoint) {
            return *seg;
        }
        let seg = self.map.segment_at(waypoint.location, waypoint.forward);
        self.waypoints.borrow_mut().push((waypoint.clone(), seg));
        seg
    }

    /// Is there a signal where routes only end between two distances of a segment?
    fn dead_end_between(&self, seg: SegId, lo: f64, hi: f64) -> bool {
        self.dead_ends.get(&seg).is_some_and(|v| v.iter().any(|&d| lo < d && d < hi - AT_SIGNAL))
    }

    /// Does the way lead past a signal where routes only end? No train gets past it by signals.
    pub fn passes_dead_end(&self, src: Pos, dst: Pos, segments: &[SegId]) -> bool {
        let last = segments.len().saturating_sub(1);
        segments.iter().enumerate().any(|(i, &seg)| {
            let lo = if i == 0 { src.1 } else { 0.0 };
            self.dead_end_between(seg, lo, if i == last { dst.1 } else { f64::INFINITY })
        })
    }

    fn search(&self, src: Pos, dst: Pos, by_signals: bool) -> Path {
        let blocked = |seg, lo, hi| by_signals && self.dead_end_between(seg, lo, hi);
        let ((sseg, sdist), (dseg, ddist)) = (src, dst);
        if sseg == dseg && ddist >= sdist - 1e-6 && !blocked(sseg, sdist, ddist) {
            return Some(((ddist - sdist).max(0.0), Arc::new(vec![sseg])));
        }
        let start = self.map.segments.get(&sseg)?;
        if blocked(sseg, sdist, f64::INFINITY) {
            return None;
        }
        let start_cost = start.length - sdist;
        let mut best: HashMap<SegId, f64> = HashMap::new();
        let mut prev: HashMap<SegId, SegId> = HashMap::new();
        let mut heap = BinaryHeap::new();
        for &n in &start.next {
            if start_cost < *best.get(&n).unwrap_or(&f64::INFINITY) {
                best.insert(n, start_cost);
                prev.insert(n, sseg);
                heap.push(HeapItem(start_cost, n));
            }
        }
        while let Some(HeapItem(cost, seg)) = heap.pop() {
            if cost > *best.get(&seg).unwrap_or(&f64::INFINITY) || cost > MAX_SEARCH {
                continue;
            }
            if seg == dseg && !blocked(seg, 0.0, ddist) {
                let mut path = vec![seg];
                loop {
                    let last = *path.last().unwrap();
                    if last == sseg && path.len() > 1 {
                        break;
                    }
                    let p = *prev.get(&last)?;
                    path.push(p);
                    if p == sseg {
                        break;
                    }
                }
                path.reverse();
                return Some((cost + ddist, Arc::new(path)));
            }
            if blocked(seg, 0.0, f64::INFINITY) {
                continue;
            }
            let Some(s) = self.map.segments.get(&seg) else { continue };
            let c2 = cost + s.length;
            for &n in &s.next {
                if c2 < *best.get(&n).unwrap_or(&f64::INFINITY) {
                    best.insert(n, c2);
                    prev.insert(n, seg);
                    heap.push(HeapItem(c2, n));
                }
            }
        }
        None
    }

    /// Occupied pieces of a train: (segment, lo, hi) walking back `length` metres from the
    /// front through `trail` (segments behind the front, oldest first, front segment last).
    pub fn tail_of(&self, front: Pos, trail: &[SegId], length: f64) -> Vec<Piece> {
        let (mut seg, dist) = front;
        let mut pieces = Vec::new();
        let mut remaining = length;
        let mut i = trail.len() as isize - 1;
        let mut hi = dist;
        loop {
            let lo = (hi - remaining).max(0.0);
            pieces.push((seg, lo, hi));
            remaining -= hi - lo;
            if remaining <= 1e-6 || i <= 0 {
                break;
            }
            i -= 1;
            seg = trail[i as usize];
            hi = self.length(seg);
        }
        pieces
    }

    /// A plausible trail for a train placed with its front at `front` (used when
    /// spawning): walks back against the track, taking the first branch at switches.
    pub fn trail_behind(&self, front: Pos, length: f64) -> Vec<SegId> {
        let (seg, dist) = front;
        let mut trail = vec![seg];
        let mut remaining = length - dist;
        let mut cur = self.reverse(seg);
        while remaining > 0.0 {
            let Some(c) = cur else { break };
            let Some(next) = self.map.segments.get(&c).map(|s| &s.next) else { break };
            let Some(&n) = next.first() else { break };
            cur = Some(n);
            match self.reverse(n) {
                Some(r) => trail.insert(0, r),
                None => break,
            }
            remaining -= self.length(n);
        }
        trail
    }
}

/// Where the switches lead now. As in the game, setting a route sets those on its way, in
/// both directions of the track; the others stay as the last route left them.
pub struct Switches {
    map: Arc<MapData>,
    next: HashMap<SegId, SegId>,
}

impl Switches {
    pub fn new(map: Arc<MapData>) -> Self {
        Self { next: map.switch_states.clone(), map }
    }

    /// RailwaySystem.setSwitchesForPathSegments, for the path and its way back.
    pub fn set_path(&mut self, path: &[SegId]) {
        for w in path.windows(2) {
            self.set(w[0], w[1]);
            let back = |s: SegId| self.map.segments.get(&s).and_then(|s| s.reverse);
            if let (Some(a), Some(b)) = (back(w[1]), back(w[0])) {
                self.set(a, b);
            }
        }
    }

    fn set(&mut self, seg: SegId, next: SegId) {
        if self.map.segments.get(&seg).is_some_and(|s| s.is_switch() && s.next.contains(&next)) {
            self.next.insert(seg, next);
        }
    }

    /// The segment a train comes to after this one.
    pub fn next(&self, seg: SegId) -> Option<SegId> {
        let s = self.map.segments.get(&seg)?;
        self.next.get(&seg).filter(|n| s.next.contains(n)).or(s.next.first()).copied()
    }

    /// The way from `src` to `dst` as the switches are set now (RailwaySystem.
    /// getDistanceBetweenSegments), at most `hops` segments: (length, segments).
    pub fn way(&self, src: Pos, dst: Pos, hops: usize) -> Option<(f64, Vec<SegId>)> {
        let (mut seg, mut length) = (src.0, -src.1);
        let mut segments = vec![seg];
        while seg != dst.0 || (segments.len() == 1 && dst.1 < src.1) {
            if segments.len() > hops {
                return None;
            }
            length += self.map.segments.get(&seg)?.length;
            seg = self.next(seg)?;
            segments.push(seg);
        }
        Some((length + dst.1, segments))
    }
}
