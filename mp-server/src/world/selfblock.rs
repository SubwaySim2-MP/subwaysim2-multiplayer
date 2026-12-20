//! Free blocks ahead of a self-block signal, as the game counts them.
//!
//! The game (ControlCenter/MainSignal.lua, Interlocking/InterlockingManager.lua): the
//! interlocking makes every self-block main
//! signal an auto-block signal when the interlocking system has autoBlock.enabled, and
//! gives it a mode from autoBlock.signals[name]. When a route is set at such a signal
//! without an interlocking route, the signal script asks getAutoBlockFreeBlocks and shows
//! its aspect for max(free blocks, 1); while the train has not entered the route the
//! aspect follows the free blocks (updateAutoBlockAspect).
//!
//! getAutoBlockFreeBlocks(ignoreTrip):
//!   mode "overlap":  own section free with hp2Overlap? no: 0. With hp1Overlap too: 2, else 1.
//!   otherwise:       own section not free: 0. Mode "hp1only": 2.
//!                    mode "blocks": 2 if the next self-block section is free (or the next
//!                    signal is no self-block signal), else 1.
//! isAutoBlockSectionFree(ignoreTrip, overlap): the signal's only non-shunting route is
//!   neither occupied nor locked by another trip, and nothing occupies `overlap` metres
//!   (default: the system's overlapLength) behind its target.
//!
//! Here "occupied" is where another train physically is and "locked" is another train's
//! movement authority (its reserved pieces). The overlap follows the track only while it
//! does not branch (the game follows the current switch positions).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::routing::{Piece, Router};
use crate::json::{as_f64, as_str, obj_get};
use crate::mapdata::{MapData, Route, SegId, Signal};

pub type Occupancy = HashMap<SegId, Vec<(f64, f64, u16)>>;

#[derive(Debug, Clone, Default)]
struct Config {
    mode: Option<String>,
    hp2_overlap: Option<f64>,
    hp1_overlap: Option<f64>,
}

pub struct SelfBlock {
    map: Arc<MapData>,
    overlap: f64,
    modes: HashMap<String, Config>,
}

pub fn taken(pieces: &[Piece], occupancy: &Occupancy, own_id: u16) -> bool {
    pieces.iter().any(|&(seg, lo, hi)| {
        occupancy
            .get(&seg)
            .is_some_and(|list| list.iter().any(|&(olo, ohi, tid)| tid != own_id && lo < ohi - 0.01 && olo < hi - 0.01))
    })
}

impl SelfBlock {
    pub fn new(map: Arc<MapData>, system: &Value) -> Self {
        let auto = obj_get(system, "autoBlock").filter(|a| a.is_object());
        let overlap = auto.and_then(|a| as_f64(obj_get(a, "overlapLength"))).unwrap_or(0.0);
        let mut modes = HashMap::new();
        if let Some(signals) = auto.and_then(|a| obj_get(a, "signals")).and_then(|s| s.as_object()) {
            for (name, c) in signals {
                if c.is_object() {
                    modes.insert(
                        name.clone(),
                        Config {
                            mode: as_str(obj_get(c, "mode")).map(str::to_string),
                            hp2_overlap: as_f64(obj_get(c, "hp2Overlap")),
                            hp1_overlap: as_f64(obj_get(c, "hp1Overlap")),
                        },
                    );
                }
            }
        }
        Self { map, overlap, modes }
    }

    fn config(&self, sig: &Signal) -> Config {
        sig.name.as_ref().and_then(|n| self.modes.get(n)).cloned().unwrap_or_default()
    }

    /// MainSignal.getAutoBlockRoute: the only non-shunting route, else None.
    pub fn block_route(sig: &Signal) -> Option<&Route> {
        let mut routes = sig.routes.iter().filter(|r| !r.shunting);
        let first = routes.next()?;
        if routes.next().is_some() {
            None
        } else {
            Some(first)
        }
    }

    fn route_pieces(&self, router: &Router, sig: &Signal, route: &Route) -> Option<Vec<Piece>> {
        let mut pieces = Vec::new();
        let n = route.segments.len();
        for (k, &seg) in route.segments.iter().enumerate() {
            if !self.map.segments.contains_key(&seg) {
                return None;
            }
            let lo = if k == 0 { sig.distance } else { 0.0 };
            let mut hi = router.length(seg);
            if k == n - 1 {
                if let Some(td) = route.target_distance {
                    hi = hi.min(td);
                }
            }
            if hi > lo {
                pieces.push(router.canonical_piece(seg, lo, hi));
            }
        }
        Some(pieces)
    }

    /// `length` metres behind the route's target, while the track does not branch.
    fn overlap_pieces(&self, router: &Router, route: &Route, length: f64) -> Vec<Piece> {
        let Some(&last) = route.segments.last() else { return vec![] };
        if length <= 0.0 {
            return vec![];
        }
        let mut seg = last;
        let mut d = route.target_distance.unwrap_or_else(|| router.length(seg));
        let mut pieces = Vec::new();
        let mut left = length;
        for _ in 0..64 {
            let take = (router.length(seg) - d).min(left);
            if take > 0.0 {
                pieces.push(router.canonical_piece(seg, d, d + take));
                left -= take;
            }
            if left <= 1e-6 {
                break;
            }
            let next = match self.map.segments.get(&seg) {
                Some(s) => &s.next,
                None => break,
            };
            if next.len() != 1 || !self.map.segments.contains_key(&next[0]) {
                break;
            }
            seg = next[0];
            d = 0.0;
        }
        pieces
    }

    /// MainSignal.isAutoBlockSectionFree. `locked`: everything other trains hold (positions
    /// and authority), `occupied`: where they physically are.
    pub fn section_free(
        &self,
        router: &Router,
        sig: &Signal,
        own_id: u16,
        locked: &Occupancy,
        occupied: &Occupancy,
        overlap: Option<f64>,
    ) -> bool {
        let Some(route) = Self::block_route(sig) else { return false };
        match self.route_pieces(router, sig, route) {
            Some(p) if !taken(&p, locked, own_id) => {}
            _ => return false,
        }
        let length = overlap.unwrap_or(self.overlap);
        !(length > 0.0 && taken(&self.overlap_pieces(router, route, length), occupied, own_id))
    }

    /// max(MainSignal.getAutoBlockFreeBlocks, 1), as the signal script uses it.
    pub fn free_blocks(&self, router: &Router, sig: &Signal, own_id: u16, locked: &Occupancy, occupied: &Occupancy) -> u32 {
        let cfg = self.config(sig);
        let mode = cfg.mode.as_deref().unwrap_or("blocks");
        if mode == "overlap" {
            if !self.section_free(router, sig, own_id, locked, occupied, cfg.hp2_overlap) {
                return 1;
            }
            return if self.section_free(router, sig, own_id, locked, occupied, cfg.hp1_overlap) { 2 } else { 1 };
        }
        if !self.section_free(router, sig, own_id, locked, occupied, None) {
            return 1;
        }
        if mode == "hp1only" {
            return 2;
        }
        let next = Self::block_route(sig).and_then(|r| r.target.as_deref()).and_then(|t| self.map.signal(t));
        match next {
            None => 1,
            Some(n) if n.auto_block => {
                if self.section_free(router, n, own_id, locked, occupied, None) {
                    2
                } else {
                    1
                }
            }
            Some(_) => 2,
        }
    }
}
