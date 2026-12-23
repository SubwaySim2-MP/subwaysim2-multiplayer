//! What a route locks besides its own track (RouteSection.findPartialSegments):
//!   * flank protection: the first metres of every other track leaving a switch on the route
//!     (up to 20 m, half the track at most),
//!   * the tracks crossing the route at a diamond crossing, whole,
//!   * at a crossing switch (slip or scissors), its other tracks wherever they come within
//!     2.5 m of the route's track (RouteSection.getCrossingSwitchSegments).
//! Protection locks only keep other routes off; two protection locks do not conflict.
//!
//! The game knows the crossing tracks (RailwaySystem.getIntersectingSegments). Exports from
//! 2026-12-21 on carry them; for older ones they are found from the track geometry: tracks
//! that cross from above at the same height without sharing a node.

use std::collections::HashMap;
use std::sync::Arc;

use super::routing::Piece;
use crate::mapdata::{MapData, SegId};

/// m: RouteSection.CROSSING_SWITCH_CLEARANCE
const CLEARANCE: f64 = 2.5;
/// m: RouteSection.CROSSING_SWITCH_NODE_RADIUS
const NODE_RADIUS: f64 = 4.0;
/// m: RouteSection.CROSSING_SWITCH_SAMPLE_STEP
const SAMPLE_STEP: f64 = 1.0;
/// m: a crossing at a different height is a bridge
const SAME_HEIGHT: f64 = 2.0;
/// m: flank protection length (findPartialSegments: min(20, half the track))
const FLANK: f64 = 20.0;

/// A lock piece: (segment, from, to) and whether it is protection only.
pub type Lock = (Piece, bool);

pub struct Crossings {
    map: Arc<MapData>,
    /// physical track -> the tracks crossing it
    crossing: HashMap<SegId, Vec<SegId>>,
    /// physical track -> the other tracks of its crossing switch that come near it
    switch_tracks: HashMap<SegId, Vec<SegId>>,
}

impl Crossings {
    pub fn new(map: Arc<MapData>) -> Self {
        let physical: Vec<SegId> = {
            let mut v: Vec<SegId> = map.segments.values().filter(|s| !s.points.is_empty()).map(|s| s.id).collect();
            v.sort();
            v
        };
        let phys = |seg: SegId| Self::physical_of(&map, seg);
        let mut crossing: HashMap<SegId, Vec<SegId>> = HashMap::new();
        let exported = map.segments.values().any(|s| s.crossing.is_some());
        if exported {
            for s in map.segments.values() {
                for &other in s.crossing.iter().flatten() {
                    let (a, b) = (phys(s.id), phys(other));
                    if a != b {
                        crossing.entry(a).or_default().push(b);
                        crossing.entry(b).or_default().push(a);
                    }
                }
            }
        } else {
            let boxes: HashMap<SegId, [f64; 4]> = physical.iter().map(|&id| (id, bbox(&map.segments[&id].points))).collect();
            for (i, &a) in physical.iter().enumerate() {
                for &b in &physical[i + 1..] {
                    let (sa, sb) = (&map.segments[&a], &map.segments[&b]);
                    let shares = match (sa.cp, sb.cp) {
                        (Some((a1, a2)), Some((b1, b2))) => a1 == b1 || a1 == b2 || a2 == b1 || a2 == b2,
                        _ => false,
                    };
                    if !shares && overlap(&boxes[&a], &boxes[&b], 0.0) && cross_same_height(sa, sb) {
                        crossing.entry(a).or_default().push(b);
                        crossing.entry(b).or_default().push(a);
                    }
                }
            }
        }
        for list in crossing.values_mut() {
            list.sort();
            list.dedup();
        }
        let mut me = Self { map: map.clone(), crossing, switch_tracks: HashMap::new() };
        let switch_tracks = physical.iter().map(|&s| (s, me.find_switch_tracks(s, &physical))).filter(|(_, v)| !v.is_empty()).collect();
        me.switch_tracks = switch_tracks;
        me
    }

    fn physical_of(map: &MapData, seg: SegId) -> SegId {
        match map.segments.get(&seg) {
            Some(s) if s.points.is_empty() => s.reverse.unwrap_or(seg),
            _ => seg,
        }
    }

    pub fn physical(&self, seg: SegId) -> SegId {
        Self::physical_of(&self.map, seg)
    }

    /// How many diamond crossings and crossing switch tracks the map has.
    pub fn counts(&self) -> (usize, usize) {
        (self.crossing.values().map(Vec::len).sum::<usize>() / 2, self.switch_tracks.len())
    }

    /// RouteSection._getCrossingSwitchTracks + getCrossingSwitchSegments.
    fn find_switch_tracks(&self, s: SegId, physical: &[SegId]) -> Vec<SegId> {
        let seg = &self.map.segments[&s];
        let Some((ca, cb)) = seg.cp else { return vec![] };
        let margin = seg.length + 10.0;
        let ends = [seg.points[0], *seg.points.last().unwrap()];
        let area = [
            ends[0][0].min(ends[1][0]) - margin,
            ends[0][1].min(ends[1][1]) - margin,
            ends[0][0].max(ends[1][0]) + margin,
            ends[0][1].max(ends[1][1]) + margin,
        ];
        let nearby: Vec<SegId> = physical
            .iter()
            .copied()
            .filter(|t| {
                let p = &self.map.segments[t].points;
                self.map.segments[t].cp.is_some() && p.iter().any(|q| area[0] <= q[0] && q[0] <= area[2] && area[1] <= q[1] && q[1] <= area[3])
            })
            .collect();
        let cp = |t: SegId| self.map.segments[&t].cp.unwrap();
        for &a in &nearby {
            let (a1, a2) = cp(a);
            if !(a == s || a1 == ca || a2 == ca || a1 == cb || a2 == cb) {
                continue;
            }
            for &b in self.crossing.get(&a).into_iter().flatten() {
                let Some((b1, b2)) = self.map.segments[&b].cp else { continue };
                let nodes = [a1, a2, b1, b2];
                let mut tracks = vec![a, b];
                for &t in &nearby {
                    let (t1, t2) = cp(t);
                    if !tracks.contains(&t) && nodes.contains(&t1) && nodes.contains(&t2) {
                        tracks.push(t);
                    }
                }
                if tracks.len() > 2 && tracks.contains(&s) {
                    return tracks.into_iter().filter(|&t| t != s && self.come_near(s, t)).collect();
                }
            }
        }
        vec![]
    }

    /// _areCrossingTracksConflicting: samples every metre, away from shared nodes, closer
    /// than the clearance.
    fn come_near(&self, a: SegId, b: SegId) -> bool {
        let (sa, sb) = (&self.map.segments[&a], &self.map.segments[&b]);
        let (Some((a1, a2)), Some((b1, b2))) = (sa.cp, sb.cp) else { return true };
        let pa = samples(sa, a1 == b1 || a1 == b2, a2 == b1 || a2 == b2);
        let pb = samples(sb, b1 == a1 || b1 == a2, b2 == a1 || b2 == a2);
        pa.iter().any(|p| pb.iter().any(|q| (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) < CLEARANCE * CLEARANCE))
    }

    /// The extra locks of a route over these segments (in driving order), each with the
    /// index of the last segment of the path that needs it.
    pub fn locks(&self, path: &[SegId], router_length: &dyn Fn(SegId) -> f64, canonical: &dyn Fn(SegId, f64, f64) -> Piece) -> Vec<(Lock, usize)> {
        let mut out: Vec<(Lock, usize)> = Vec::new();
        let mut i = 0;
        let mut add = |lock: Lock, i: usize| match out.iter_mut().find(|l| l.0 .0 == lock.0) {
            Some(l) => {
                l.0 .1 &= lock.1;
                l.1 = l.1.max(i);
            }
            None => out.push((lock, i)),
        };
        while let Some(&seg) = path.get(i) {
            // flank protection, both directions
            let s = &self.map.segments[&seg];
            if let Some(&next) = path.get(i + 1) {
                for &other in s.next.iter().filter(|&&o| o != next) {
                    add((canonical(other, 0.0, FLANK.min(0.5 * router_length(other))), true), i);
                }
            }
            if i > 0 {
                if let (Some(back), Some(prev_back)) = (s.reverse, self.map.segments.get(&path[i - 1]).and_then(|p| p.reverse)) {
                    // the switch is where this segment starts: passed with the one before
                    for &other in self.map.segments[&back].next.iter().filter(|&&o| o != prev_back) {
                        add((canonical(other, 0.0, FLANK.min(0.5 * router_length(other))), true), i - 1);
                    }
                }
            }
            let p = self.physical(seg);
            for &c in self.crossing.get(&p).into_iter().flatten() {
                add((canonical(c, 0.0, router_length(c)), false), i);
            }
            for &c in self.switch_tracks.get(&p).into_iter().flatten() {
                add((canonical(c, 0.0, router_length(c)), true), i);
            }
            i += 1;
        }
        // the route's own track is no protection (findPartialSegments resets the flag)
        out.retain(|l| !path.iter().any(|&seg| canonical(seg, 0.0, router_length(seg)).0 == l.0 .0 .0 && l.0 .1));
        out
    }
}

fn bbox(points: &[[f64; 2]]) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in points {
        b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
    }
    b
}

fn overlap(a: &[f64; 4], b: &[f64; 4], margin: f64) -> bool {
    a[0] <= b[2] + margin && b[0] <= a[2] + margin && a[1] <= b[3] + margin && b[1] <= a[3] + margin
}

/// Do the two tracks cross from above where they are at the same height?
fn cross_same_height(a: &crate::mapdata::Segment, b: &crate::mapdata::Segment) -> bool {
    let height = |s: &crate::mapdata::Segment, k: usize, t: f64| match (s.heights.get(k), s.heights.get(k + 1)) {
        (Some(h0), Some(h1)) => Some(h0 + (h1 - h0) * t),
        _ => None,
    };
    for k in 0..a.points.len().saturating_sub(1) {
        for m in 0..b.points.len().saturating_sub(1) {
            let (p1, p2, q1, q2) = (a.points[k], a.points[k + 1], b.points[m], b.points[m + 1]);
            let d = (p2[0] - p1[0]) * (q2[1] - q1[1]) - (p2[1] - p1[1]) * (q2[0] - q1[0]);
            if d.abs() < 1e-9 {
                continue;
            }
            let t = ((q1[0] - p1[0]) * (q2[1] - q1[1]) - (q1[1] - p1[1]) * (q2[0] - q1[0])) / d;
            let u = ((q1[0] - p1[0]) * (p2[1] - p1[1]) - (q1[1] - p1[1]) * (p2[0] - p1[0])) / d;
            if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                return match (height(a, k, t), height(b, m, u)) {
                    (Some(za), Some(zb)) => (za - zb).abs() < SAME_HEIGHT,
                    _ => true,
                };
            }
        }
    }
    false
}

/// _sampleTrack: points every metre, without those near a skipped end.
fn samples(s: &crate::mapdata::Segment, skip_start: bool, skip_end: bool) -> Vec<[f64; 2]> {
    let n = s.points.len();
    if n < 2 {
        return s.points.clone();
    }
    let mut out = Vec::new();
    let mut d = 0.0;
    while d <= s.length {
        if (!skip_start || d >= NODE_RADIUS) && (!skip_end || d <= s.length - NODE_RADIUS) {
            // the export spaces its points evenly over the length
            let x = d / s.length.max(1e-9) * (n - 1) as f64;
            let k = (x.floor() as usize).min(n - 2);
            let f = x - k as f64;
            let (p, q) = (s.points[k], s.points[k + 1]);
            out.push([p[0] + (q[0] - p[0]) * f, p[1] + (q[1] - p[1]) * f]);
        }
        d += SAMPLE_STEP;
    }
    out
}
