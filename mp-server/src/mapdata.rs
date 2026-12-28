//! Track network of a map, loaded from the file the mod exports (SWS2_MultiplayerServerExport/Lua/MPX_MapExport.lua).
//!
//! The game writes it to Documents/My Games/SubwaySim 2/MP_Map_<map>.lua; the content is
//! JSON despite the extension. Segments are directed: every physical track piece exists
//! twice, `reverse` links the two directions. Distances are metres from the segment start
//! in its own direction, as in the game's RailwaySystem.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use crate::json::{arr, as_f64, as_i64, as_str, entries, ints, obj_get, read_file, truthy};

pub const FORMAT: &str = "SWS2_Multiplayer.map";
/// The format id before the mod was renamed (2026-12-19); such exports still load.
pub const FORMAT_LEGACY: &str = "UBahnSimBerlin_Multiplayer.map";
pub const FORMAT_VERSION: i64 = 1;

pub type SegId = i64;

/// metres a point may be off the track (segment_at)
const AT_LOCATION: f64 = 10.0;

/// Piecewise constant value along a segment (speed limit, operation mode, ...).
#[derive(Debug, Clone, Default)]
pub struct Channel {
    pub start: Option<f64>,
    pub distances: Vec<f64>,
    pub values: Vec<Option<f64>>,
}

impl Channel {
    fn parse(v: &Value) -> Channel {
        let mut changes: Vec<(f64, Option<f64>)> = arr(obj_get(v, "changes"))
            .iter()
            .filter_map(|c| {
                let a = c.as_array()?;
                Some((as_f64(a.first())?, as_f64(a.get(1))))
            })
            .collect();
        changes.sort_by(|a, b| a.0.total_cmp(&b.0));
        Channel {
            start: as_f64(obj_get(v, "start")),
            distances: changes.iter().map(|c| c.0).collect(),
            values: changes.iter().map(|c| c.1).collect(),
        }
    }

    /// The value at `distance` (bisect_right over the change positions).
    pub fn at(&self, distance: f64) -> Option<f64> {
        let i = self.distances.partition_point(|&d| d <= distance);
        if i == 0 {
            self.start
        } else {
            self.values[i - 1]
        }
    }
}

impl Channel {
    /// The lowest value above 0 between two distances.
    pub fn min_between(&self, lo: f64, hi: f64) -> Option<f64> {
        let changes = self.distances.iter().zip(&self.values).filter(|c| lo < *c.0 && *c.0 < hi).filter_map(|c| *c.1);
        self.at(lo).into_iter().chain(changes).filter(|v| *v > 0.0).reduce(f64::min)
    }
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub id: SegId,
    pub length: f64,
    pub reverse: Option<SegId>,
    pub next: Vec<SegId>,
    pub channels: HashMap<String, Channel>,
    /// the track from above, x and y in metres (only on one of the two directions)
    pub points: Vec<[f64; 2]>,
    /// the height of each point, m
    pub heights: Vec<f64>,
    /// the control points (nodes) at its ends (RailwaySystem.getControlPoints)
    pub cp: Option<(i64, i64)>,
    /// the tracks crossing it (RailwaySystem.getIntersectingSegments; exports since 2026-12-21)
    pub crossing: Option<Vec<SegId>>,
}

impl Segment {
    fn parse(v: &Value) -> Option<Segment> {
        let points = arr(obj_get(v, "points"));
        Some(Segment {
            id: as_i64(obj_get(v, "id"))?,
            length: as_f64(obj_get(v, "length")).unwrap_or(0.0),
            reverse: as_i64(obj_get(v, "reverse")),
            next: ints(obj_get(v, "next")),
            channels: entries(obj_get(v, "channels")).map(|(k, c)| (k.clone(), Channel::parse(c))).collect(),
            points: points
                .iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    Some([as_f64(p.first())?, as_f64(p.get(1))?])
                })
                .collect(),
            heights: points.iter().filter_map(|p| as_f64(p.as_array()?.get(2))).collect(),
            cp: match arr(obj_get(v, "cp")) {
                [a, b] => as_i64(Some(a)).zip(as_i64(Some(b))).filter(|&(a, b)| a != 0 && b != 0),
                _ => None,
            },
            crossing: obj_get(v, "crossing").map(|c| ints(Some(c))),
        })
    }

    /// CCT_OperationMode: 1 with routes, 2 without; nothing or 0 counts as 1.
    pub fn operation_mode(&self, distance: f64) -> Option<f64> {
        self.channels.get("OperationMode").and_then(|c| c.at(distance))
    }

    pub fn is_switch(&self) -> bool {
        self.next.len() > 1
    }
}

/// Signal_AspectType Stop and EndOfTracks
const STOP_ASPECTS: [i64; 2] = [2, 6];

/// A departing route of a main signal (the game's signal pathfinding, as exported).
#[derive(Debug, Clone)]
pub struct Route {
    pub target: Option<String>,
    pub segments: Vec<SegId>,
    pub priority: f64,
    pub shunting: bool,
    pub target_distance: Option<f64>,
    /// the game runs this route on sight whatever the train (RouteSection.getRequiresOnSight):
    /// (aspect, limit) its signal shows for it
    pub on_sight: Option<Shown>,
}

/// An aspect and its speed limit (0: the signal stays at stop).
pub type Shown = (String, Option<f64>);

/// What a probed signal shows for a route (MPX_MapExport.probeRouteSpeeds).
#[derive(Debug, Clone, Default)]
pub struct RouteSpeeds {
    /// (aspect, limit) for a route without a signal speed
    pub free: Option<(String, Option<f64>)>,
    /// (route signal speed, aspect, limit)
    pub speeds: Vec<(f64, String, Option<f64>)>,
    /// aspect -> limit, where the signal shows the aspect an interlocking route asks for
    pub interlocking: Vec<(String, Option<f64>)>,
    /// the same for a self-block signal with only one free block, where that differs
    pub one_block: Option<Box<RouteSpeeds>>,
    /// what it shows for a train on sight (exports since 2026-12-26)
    pub on_sight: Option<Shown>,
}

fn parse_shown(v: Option<&Value>) -> Option<Shown> {
    let a = v?.as_array()?;
    Some((as_str(a.first()).unwrap_or("").to_string(), as_f64(a.get(1))))
}

impl Route {
    fn parse(v: &Value) -> Route {
        Route {
            target: as_str(obj_get(v, "target")).map(str::to_string),
            segments: ints(obj_get(v, "segments")),
            priority: as_f64(obj_get(v, "priority")).unwrap_or(0.0),
            shunting: obj_get(v, "shunting").and_then(|b| b.as_bool()).unwrap_or(false),
            target_distance: as_f64(obj_get(v, "targetDistance")),
            on_sight: parse_shown(obj_get(v, "onSight")),
        }
    }
}

impl RouteSpeeds {
    fn parse(v: &Value) -> Option<RouteSpeeds> {
        let o = v.as_object()?;
        let free = parse_shown(o.get("free"));
        let speeds = arr(o.get("speeds"))
            .iter()
            .filter_map(|r| {
                let a = r.as_array()?;
                if a.len() < 3 {
                    return None;
                }
                Some((as_f64(a.first())?, as_str(a.get(1)).unwrap_or("").to_string(), as_f64(a.get(2))))
            })
            .collect();
        let interlocking = o
            .get("interlocking")
            .and_then(|i| i.as_object())
            .map(|m| m.iter().map(|(k, v)| (k.clone(), as_f64(Some(v)))).collect())
            .unwrap_or_default();
        let one_block = o.get("oneBlock").and_then(RouteSpeeds::parse).map(Box::new);
        Some(RouteSpeeds { free, speeds, interlocking, one_block, on_sight: parse_shown(o.get("onSight")) })
    }

    pub fn interlocking_limit(&self, aspect: &str) -> Option<Option<f64>> {
        self.interlocking.iter().find(|(a, _)| a == aspect).map(|(_, v)| *v)
    }
}

#[derive(Debug, Clone)]
pub struct Signal {
    pub id: String,
    pub name: Option<String>,
    pub cls: Option<String>,
    pub segment: Option<SegId>,
    pub distance: f64,
    pub speed_limit: Option<f64>,
    pub routes: Vec<Route>,
    /// SignalDataContainer: route speed (since 2026-12-17)
    pub signal_speed_limit: Option<f64>,
    pub shunting_only: bool,
    /// a main signal that counts for shunting trains only (MainSignal.isRelevantForFilter), such as
    /// Hamburg's stop sign for trains that turn
    pub shunting_sign: bool,
    /// main signals: aspect name -> speed
    pub aspects: Option<Vec<(String, Option<f64>)>>,
    /// main signals: aspect name -> speed at which the AI passes it (speedLimitAI), where one has it
    pub aspects_ai: Vec<(String, f64)>,
    /// what a way past it counts more, in 10 m (RoutingPrioritySignal); infinite: closed
    pub routing_priority: f64,
    /// main signals: aspect name -> Signal_AspectType
    pub aspect_types: Vec<(String, i64)>,
    pub auto_block: bool,
    /// a main signal; markers, signs, magnets and advance signals are none
    pub main: bool,
    /// may a route end here (canTerminateRoute)?
    pub terminates_route: bool,
    pub route_speeds: Option<RouteSpeeds>,
    /// SpeedLimitType: 1 Signal, 2 Sign, 3 TempSign
    pub limit_type: Option<i64>,
    /// a higher limit counts from the first bogie on (immediateSpeedLimitIncrease; exports of
    /// SWS2_MultiplayerServerExport 0.9.4 or newer)
    pub immediate_limit: bool,
    /// a sign that ends every other limit where the train's front passes it (supersedesAllLimits; as
    /// above)
    pub supersedes_limits: bool,
}

impl Signal {
    fn parse(v: &Value) -> Option<Signal> {
        let aspects = obj_get(v, "aspects");
        Some(Signal {
            id: as_str(obj_get(v, "id"))?.to_string(),
            name: as_str(obj_get(v, "name")).map(str::to_string),
            cls: as_str(obj_get(v, "class")).map(str::to_string),
            segment: as_i64(obj_get(v, "segment")),
            distance: as_f64(obj_get(v, "distance")).unwrap_or(0.0),
            speed_limit: as_f64(obj_get(v, "speedLimit")),
            routes: arr(obj_get(v, "routes")).iter().map(Route::parse).collect(),
            signal_speed_limit: as_f64(obj_get(v, "signalSpeedLimit")),
            shunting_only: truthy(obj_get(v, "shuntingOnly")),
            shunting_sign: truthy(obj_get(v, "forShunting")),
            aspects: aspects.filter(|a| a.is_object()).map(|a| entries(Some(a)).map(|(k, a)| (k.clone(), as_f64(obj_get(a, "speed")))).collect()),
            aspect_types: entries(aspects).filter_map(|(k, a)| Some((k.clone(), as_i64(obj_get(a, "type"))?))).collect(),
            aspects_ai: entries(aspects).filter_map(|(k, a)| Some((k.clone(), as_f64(obj_get(a, "speedAI"))?))).collect(),
            auto_block: truthy(obj_get(v, "autoBlock")),
            // only main signals have it (MainSignal.getIsAutoBlockEnabled)
            main: obj_get(v, "autoBlock").is_some(),
            terminates_route: truthy(obj_get(v, "terminatesRoute")),
            route_speeds: obj_get(v, "routeSpeeds").and_then(RouteSpeeds::parse),
            limit_type: as_i64(obj_get(v, "limitType")),
            immediate_limit: truthy(obj_get(v, "limitImmediate")),
            supersedes_limits: truthy(obj_get(v, "limitSupersedes")),
            routing_priority: if truthy(obj_get(v, "routingClosed")) { f64::INFINITY } else { as_f64(obj_get(v, "routingPriority")).unwrap_or(0.0) },
        })
    }

    /// A speed limit sign (SpeedLimitSignal of type Sign or TempSign), any class.
    pub fn is_speed_sign(&self) -> bool {
        if !self.routes.is_empty() || !matches!(self.speed_limit, Some(v) if v != 0.0) {
            return false;
        }
        match self.limit_type {
            Some(t) => t == 2 || t == 3,
            None => self.cls.as_deref() == Some("SpeedLimitSignal"),
        }
    }

    /// A board that changes the limit of the last main signal (SpeedLimitSignal.isSignalBoard),
    /// as Hamburg's behind the switches of a diverging route.
    pub fn is_signal_board(&self) -> bool {
        self.limit_type == Some(1) && self.cls.as_deref() == Some("SpeedLimitSignal") && matches!(self.speed_limit, Some(v) if v > 0.0)
    }

    /// Is the aspect one that stops a train (MainSignal.getShowsStopAspect)?
    pub fn is_stop_aspect(&self, aspect: &str) -> bool {
        self.aspect_types.iter().any(|(a, t)| a == aspect && STOP_ASPECTS.contains(t))
    }

    /// The game takes a train that has reached it for logged in (LoginTrigger).
    pub fn is_login(&self) -> bool {
        self.cls.as_deref().is_some_and(|c| c.contains("LoginTrigger"))
    }

    /// May a driver find it at stop?
    pub fn can_show_stop(&self) -> bool {
        self.main && self.aspect_types.iter().any(|(_, t)| STOP_ASPECTS.contains(t))
    }

    /// Has it an aspect to pass it at?
    pub fn can_show_proceed(&self) -> bool {
        self.aspect_types.iter().any(|(_, t)| !STOP_ASPECTS.contains(t))
    }

    /// Routes end here and none goes on: Hamburg's end of route signals, buffer stops. No way
    /// along the signals leads past it (RoutePathfinding.findRoute).
    pub fn is_dead_end(&self) -> bool {
        self.terminates_route && self.routes.is_empty() && self.can_show_stop() && !self.can_show_proceed()
    }

    pub fn aspect_speed(&self, aspect: &str) -> Option<Option<f64>> {
        self.aspects.as_ref()?.iter().find(|(a, _)| a == aspect).map(|(_, v)| *v)
    }
}

/// [from length, to length, segment, distance]
pub type StopRange = (f64, f64, SegId, f64);

#[derive(Debug, Clone)]
pub struct Platform {
    pub number: String,
    pub segments: Vec<SegId>,
    /// where it starts on the first of its segments, and ends on the last
    pub range: Option<(f64, f64)>,
    pub aim_segments: Vec<Option<SegId>>,
    pub aim_distances: Vec<Option<f64>>,
    /// per direction: where the game stops a train of that length, or None: the aim point
    pub stop_points: Vec<Option<Vec<StopRange>>>,
}

/// Rounded to a whole number, a half to the even one.
pub fn round_half_even(x: f64) -> f64 {
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        x.round()
    }
}

impl Platform {
    fn parse(v: &Value) -> Platform {
        Platform {
            number: match obj_get(v, "number") {
                Some(Value::String(n)) => n.clone(),
                Some(n) => n.to_string(),
                None => String::new(),
            },
            segments: ints(obj_get(v, "segments")),
            range: as_f64(obj_get(v, "sourceDistance")).zip(as_f64(obj_get(v, "targetDistance"))),
            aim_segments: arr(obj_get(v, "aimSegments")).iter().map(|n| as_i64(Some(n))).collect(),
            aim_distances: arr(obj_get(v, "aimDistances")).iter().map(|n| as_f64(Some(n))).collect(),
            stop_points: arr(obj_get(v, "stopPoints"))
                .iter()
                .map(|dir| {
                    let ranges: Vec<StopRange> = dir
                        .as_array()?
                        .iter()
                        .filter_map(|r| {
                            let a = r.as_array()?;
                            Some((
                                as_f64(a.first())?,
                                as_f64(a.get(1))?,
                                as_i64(a.get(2))?,
                                as_f64(a.get(3))?,
                            ))
                        })
                        .collect();
                    if ranges.is_empty() {
                        None
                    } else {
                        Some(ranges)
                    }
                })
                .collect(),
        }
    }

    /// (segment, distance) where a train of `length` metres stops for direction 1 or 2, as
    /// the game picks it (stop boards, the map's aim offset); the aim point without stop
    /// point data or length. None if the platform has no aim point that way.
    pub fn stop_point(&self, direction: usize, length: Option<f64>) -> Option<(SegId, f64)> {
        if self.aim_segments.len() < direction {
            return None;
        }
        let mut seg = self.aim_segments[direction - 1];
        let mut dist = self.aim_distances.get(direction - 1).copied().flatten();
        if let (Some(Some(ranges)), Some(length)) = (self.stop_points.get(direction - 1), length) {
            if !ranges.is_empty() && length > 0.0 {
                let n = round_half_even(length).max(ranges[0].0).min(ranges[ranges.len() - 1].1);
                for &(lo, hi, s, d) in ranges {
                    if lo <= n && n <= hi {
                        seg = Some(s);
                        dist = Some(d);
                        break;
                    }
                }
            }
        }
        Some((seg?, dist?))
    }
}

#[derive(Debug, Clone)]
pub struct Station {
    pub name_short: String,
    pub name_full: Option<String>,
    /// in export order
    pub platforms: Vec<Platform>,
}

impl Station {
    fn parse(v: &Value) -> Option<Station> {
        Some(Station {
            name_short: as_str(obj_get(v, "nameShort"))?.to_string(),
            name_full: as_str(obj_get(v, "nameFull")).map(str::to_string),
            platforms: arr(obj_get(v, "platforms")).iter().map(Platform::parse).collect(),
        })
    }

    pub fn platform(&self, number: &str) -> Option<&Platform> {
        self.platforms.iter().find(|p| p.number == number)
    }
}

#[derive(Debug)]
pub struct MapData {
    pub source: String,
    pub map_name: String,
    pub export_errors: i64,
    pub segments: HashMap<SegId, Segment>,
    pub signals: Vec<Signal>,
    pub signal_index: HashMap<String, usize>,
    pub stations: HashMap<String, Station>,
    /// signal indices by directed segment, by distance
    pub signals_by_segment: HashMap<SegId, Vec<usize>>,
    /// where the switches lead when the game starts: segment -> next segment
    pub switch_states: HashMap<SegId, SegId>,
}

/// RailwaySystem.getSwitchStates names a switch by the segment that leads *away* from its
/// tip: {"821": 822} means that a train on 820, the other direction of 821, goes on to 822.
fn parse_switch_states(states: Option<&Value>, segments: &HashMap<SegId, Segment>) -> HashMap<SegId, SegId> {
    let Some(states) = states.and_then(|s| s.as_object()) else { return HashMap::new() };
    states
        .iter()
        .filter_map(|(key, next)| {
            let next = as_i64(Some(next))?;
            let tip = segments.get(&key.parse().ok()?)?.reverse?;
            segments.get(&tip)?.next.contains(&next).then_some((tip, next))
        })
        .collect()
}

/// Exports before 2026-12-27 don't say which signals are for shunting: only shunting routes lead there.
fn mark_shunting_signs(signals: &mut [Signal], index: &HashMap<String, usize>) {
    let targets = |shunting: bool| -> HashSet<usize> {
        let routes = signals.iter().flat_map(|s| &s.routes).filter(|r| r.shunting == shunting);
        routes.filter_map(|r| index.get(r.target.as_ref()?).copied()).collect()
    };
    let (shunting, normal) = (targets(true), targets(false));
    for i in shunting.difference(&normal) {
        signals[*i].shunting_sign |= signals[*i].main;
    }
}

/// The signals of each segment, in the order a train passes them.
fn signals_by_segment(signals: &[Signal]) -> HashMap<SegId, Vec<usize>> {
    let mut out: HashMap<SegId, Vec<usize>> = HashMap::new();
    for (i, s) in signals.iter().enumerate() {
        if let Some(seg) = s.segment {
            out.entry(seg).or_default().push(i);
        }
    }
    for list in out.values_mut() {
        list.sort_by(|a, b| signals[*a].distance.total_cmp(&signals[*b].distance));
    }
    out
}

impl MapData {
    pub fn load(path: &Path) -> Result<MapData, String> {
        Self::from_value(&read_file(path)?, path.display().to_string())
    }

    pub fn from_value(v: &Value, source: String) -> Result<MapData, String> {
        let format = as_str(obj_get(v, "format")).unwrap_or("");
        if format != FORMAT && format != FORMAT_LEGACY {
            return Err(format!("not a map export (format {format:?})"));
        }
        let version = as_i64(obj_get(v, "version"));
        if version != Some(FORMAT_VERSION) {
            return Err(format!("unsupported map format version {version:?} (expected {FORMAT_VERSION})"));
        }
        let segments = arr(obj_get(v, "segments")).iter().filter_map(Segment::parse).map(|s| (s.id, s)).collect();
        let mut signals: Vec<Signal> = arr(obj_get(v, "signals")).iter().filter_map(Signal::parse).collect();
        let signal_index = signals.iter().enumerate().map(|(i, s)| (s.id.clone(), i)).collect();
        mark_shunting_signs(&mut signals, &signal_index);
        let stations = arr(obj_get(v, "stations")).iter().filter_map(Station::parse).map(|s| (s.name_short.clone(), s)).collect();
        Ok(MapData {
            source,
            map_name: as_str(obj_get(v, "mapName")).unwrap_or("").to_string(),
            export_errors: as_i64(obj_get(v, "errors")).unwrap_or(0),
            switch_states: parse_switch_states(obj_get(v, "switchStates"), &segments),
            segments,
            signals_by_segment: signals_by_segment(&signals),
            signals,
            signal_index,
            stations,
        })
    }

    pub fn signal(&self, id: &str) -> Option<&Signal> {
        self.signal_index.get(id).map(|&i| &self.signals[i])
    }

    /// Where a point of the track is from above (x, y in metres), None without geometry.
    pub fn position(&self, segment: SegId, distance: f64) -> Option<[f64; 2]> {
        let mut seg = self.segments.get(&segment)?;
        let mut distance = distance;
        if seg.points.is_empty() {
            distance = seg.length - distance;
            seg = self.segments.get(&seg.reverse?)?;
        }
        let steps: Vec<f64> =
            seg.points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).collect();
        let total: f64 = steps.iter().sum();
        // the samples cut corners and leave out the gradient: scale to the track's length
        let mut left = if seg.length > 0.0 { distance.clamp(0.0, seg.length) / seg.length * total } else { 0.0 };
        for (i, &step) in steps.iter().enumerate() {
            if left <= step && step > 0.0 {
                let (a, b, f) = (seg.points[i], seg.points[i + 1], left / step);
                return Some([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]);
            }
            left -= step;
        }
        seg.points.last().copied()
    }

    /// Whether a point is within `reach` m of a piece of track (from `lo` to `hi` on a segment) seen
    /// from above, and within `height` m of its height. No geometry: no.
    pub fn is_near(&self, segment: SegId, lo: f64, hi: f64, at: [f64; 3], reach: f64, height: f64) -> bool {
        let Some(mut seg) = self.segments.get(&segment) else { return false };
        let (mut lo, mut hi) = (lo, hi);
        if seg.points.is_empty() {
            (lo, hi) = (seg.length - hi, seg.length - lo);
            let Some(other) = seg.reverse.and_then(|r| self.segments.get(&r)) else { return false };
            seg = other;
        }
        let steps: Vec<f64> = seg.points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).collect();
        let total: f64 = steps.iter().sum();
        let scale = if seg.length > 0.0 { total / seg.length } else { 0.0 }; // as in `position`
        let (lo, hi) = (lo * scale, hi * scale);
        let mut begin = 0.0;
        for (i, &step) in steps.iter().enumerate() {
            let (from, to) = ((lo - begin).max(0.0), (hi - begin).min(step));
            begin += step;
            if step <= 0.0 || from > to {
                continue;
            }
            let (a, b) = (seg.points[i], seg.points[i + 1]);
            let along = [(b[0] - a[0]) / step, (b[1] - a[1]) / step];
            let f = ((at[0] - a[0]) * along[0] + (at[1] - a[1]) * along[1]).clamp(from, to);
            let off = (a[0] + along[0] * f - at[0]).hypot(a[1] + along[1] * f - at[1]);
            let level = seg.heights.get(i).zip(seg.heights.get(i + 1)).is_none_or(|(p, q)| (p + (q - p) * f / step - at[2]).abs() <= height);
            if off <= reach && level {
                return true;
            }
        }
        false
    }

    /// The track at a point, in the direction nearer to `forward` (RailwaySystem.
    /// getSegmentAtLocation). None: no track within AT_LOCATION metres.
    pub fn segment_at(&self, location: [f64; 3], forward: [f64; 3]) -> Option<SegId> {
        let mut best: Option<(f64, SegId, bool)> = None;
        for seg in self.segments.values() {
            for (i, w) in seg.points.windows(2).enumerate() {
                let height = |i: usize| seg.heights.get(i).copied().unwrap_or(location[2]);
                let a = [w[0][0], w[0][1], height(i)];
                let along = [w[1][0] - a[0], w[1][1] - a[1], height(i + 1) - a[2]];
                let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
                let square = dot(along, along);
                if square <= 0.0 {
                    continue;
                }
                let to = [location[0] - a[0], location[1] - a[1], location[2] - a[2]];
                let f = (dot(to, along) / square).clamp(0.0, 1.0);
                let off = [to[0] - along[0] * f, to[1] - along[1] * f, to[2] - along[2] * f];
                let distance = dot(off, off).sqrt();
                if distance <= AT_LOCATION && best.is_none_or(|b| (distance, seg.id) < (b.0, b.1)) {
                    best = Some((distance, seg.id, dot(along, forward) >= 0.0));
                }
            }
        }
        let (_, id, same) = best?;
        if same { Some(id) } else { self.segments[&id].reverse }
    }

    /// Problems; an empty list means the network is consistent.
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut ids: Vec<&SegId> = self.segments.keys().collect();
        ids.sort();
        for id in ids {
            let seg = &self.segments[id];
            if seg.length <= 0.0 {
                problems.push(format!("segment {}: length {}", seg.id, seg.length));
            }
            match seg.reverse.and_then(|r| self.segments.get(&r)) {
                None => problems.push(format!("segment {}: reverse {:?} missing", seg.id, seg.reverse)),
                Some(rev) if rev.reverse != Some(seg.id) => {
                    problems.push(format!("segment {}: reverse {} does not point back", seg.id, rev.id))
                }
                Some(rev) if (rev.length - seg.length).abs() > 0.01 => {
                    problems.push(format!("segment {}: length differs from its reverse", seg.id))
                }
                _ => {}
            }
            for n in &seg.next {
                if !self.segments.contains_key(n) {
                    problems.push(format!("segment {}: next {n} missing", seg.id));
                }
            }
        }
        for sig in &self.signals {
            if !sig.segment.is_some_and(|s| self.segments.contains_key(&s)) {
                problems.push(format!("signal {}: segment {:?} missing", sig.id, sig.segment));
            }
            for r in &sig.routes {
                if let Some(t) = &r.target {
                    if !self.signal_index.contains_key(t) {
                        problems.push(format!("signal {}: route target {t} missing", sig.id));
                    }
                }
                if let Some(s) = r.segments.iter().find(|s| !self.segments.contains_key(s)) {
                    problems.push(format!("signal {}: route segment {s} missing", sig.id));
                }
            }
        }
        for st in self.stations.values() {
            for p in &st.platforms {
                if let Some(s) = p.segments.iter().find(|s| !self.segments.contains_key(s)) {
                    problems.push(format!("platform {}/{}: segment {s} missing", st.name_short, p.number));
                }
            }
        }
        problems
    }

    pub fn summary(&self) -> String {
        let physical: Vec<&Segment> =
            self.segments.values().filter(|s| s.reverse.is_none_or(|r| s.id < r)).collect();
        let length: f64 = physical.iter().map(|s| s.length).sum();
        let switches = self.segments.values().filter(|s| s.is_switch()).count();
        let routes: usize = self.signals.iter().map(|s| s.routes.len()).sum();
        let platforms: usize = self.stations.values().map(|s| s.platforms.len()).sum();
        format!(
            "map {}: {} directed segments ({} physical, {:.1} km), {} switch branches, {} signals with {} routes, {} stations with {} platforms{}",
            if self.map_name.is_empty() { "?" } else { &self.map_name },
            self.segments.len(),
            physical.len(),
            length / 1000.0,
            switches,
            self.signals.len(),
            routes,
            self.stations.len(),
            platforms,
            if self.export_errors != 0 { format!(", {} export errors", self.export_errors) } else { String::new() }
        )
    }
}
