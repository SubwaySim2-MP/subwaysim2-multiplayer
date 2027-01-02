//! The live map: a web page on the WebSocket port, showing the track network and the
//! trains to anybody with a browser (config `web_map`, off by default).
//!
//! The page is one embedded file (`web/map.html`). A plain HTTP request on the WebSocket
//! port gets it (`serve`); the page then opens a WebSocket to the same address and asks
//! with JSON text messages, like the launcher does:
//!   {"type": "map"}   the track network, once
//!   {"type": "live"}  clock, trains, signals and players; the page asks again after each
//!                     answer, so a slow browser never piles up messages here
//! A server with a password wants the usual login (mp_proto::auth) first. The page connects to
//! the very address it was loaded from, so it also works in a folder of a reverse proxy.
//!
//! Coordinates are metres, x to the east and y to the south (Unreal's axes).

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::avatars::Place;
use crate::mapdata::MapData;
use crate::world::traffic::{CarDraw, Doors, State, Train};
use crate::world::{weather_name, World};

const PAGE: &str = include_str!("../web/map.html");
/// points along a train the page draws it with
const TRAIN_POINTS: usize = 7;
const MAX_HEAD: usize = 16 * 1024;

// -- HTTP ------------------------------------------------------------------------------

/// The head of the request on a new connection. Only looks at it, so the WebSocket handshake
/// can still read it. None: gone, or not a request.
pub async fn request_head(stream: &TcpStream) -> Option<String> {
    let mut buf = vec![0u8; MAX_HEAD];
    let mut seen = 0;
    loop {
        let n = stream.peek(&mut buf).await.ok()?;
        // TLS (wss:// without a proxy) starts with another byte: closed at once, the launcher then says why
        if n == 0 || !buf[0].is_ascii_alphabetic() {
            return None;
        }
        if let Some(end) = head_end(&buf[..n]) {
            return Some(String::from_utf8_lossy(&buf[..end]).into_owned());
        }
        if n == buf.len() {
            return None;
        }
        if n == seen {
            // peek returns at once with the same bytes until more arrive
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        seen = n;
    }
}

fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// Does it ask for a WebSocket connection, or for a page?
pub fn wants_websocket(head: &str) -> bool {
    head.lines().skip(1).any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("upgrade") && v.to_ascii_lowercase().contains("websocket")
        })
    })
}

/// (status line, content type, body) for a request line.
fn respond(request_line: &str, enabled: bool) -> (&'static str, &'static str, &'static str) {
    let mut parts = request_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let text = "text/plain; charset=utf-8";
    if method != "GET" && method != "HEAD" {
        return ("405 Method Not Allowed", text, "Method not allowed\n");
    }
    match target.split('?').next().unwrap_or("") {
        "/" | "/index.html" if enabled => ("200 OK", "text/html; charset=utf-8", PAGE),
        "/" | "/index.html" => ("404 Not Found", text, "SubwaySim 2 multiplayer server. The live map is off (web_map in mp-server.toml).\n"),
        _ => ("404 Not Found", text, "Not found\n"),
    }
}

/// Answer a plain HTTP request and close the connection.
pub async fn serve(stream: TcpStream, enabled: bool) -> std::io::Result<()> {
    answer(stream, |line| respond(line, enabled)).await
}

/// Turn down a request, for a page or a WebSocket: too many connections. Behind a proxy a
/// connection that is only closed would look like a server that is down.
pub async fn refuse(stream: TcpStream) -> std::io::Result<()> {
    answer(stream, |_| ("429 Too Many Requests", "text/plain; charset=utf-8", "Too many connections from your address\n")).await
}

async fn answer(mut stream: TcpStream, respond: impl Fn(&str) -> (&'static str, &'static str, &'static str)) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while head_end(&head).is_none() && head.len() < MAX_HEAD {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&head);
    let line = head.lines().next().unwrap_or("");
    let (status, content_type, body) = respond(line);
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
         connect-src 'self' ws: wss:; img-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !line.starts_with("HEAD ") {
        stream.write_all(body.as_bytes()).await?;
    }
    stream.shutdown().await
}

// -- the track network -----------------------------------------------------------------

fn round(v: f64, step: f64) -> f64 {
    (v * step).round() / step
}

fn point(p: [f64; 2]) -> Value {
    json!([round(p[0], 10.0), round(p[1], 10.0)])
}

fn mean(points: &[[f64; 2]]) -> Option<[f64; 2]> {
    let n = points.len() as f64;
    (!points.is_empty()).then(|| [points.iter().map(|p| p[0]).sum::<f64>() / n, points.iter().map(|p| p[1]).sum::<f64>() / n])
}

/// Signals the page draws, as indices into MapData::signals: those routes start at. The
/// page and `live_json` name a signal by its place in this list.
fn route_signals(map: &MapData) -> Vec<usize> {
    (0..map.signals.len()).filter(|&i| !map.signals[i].routes.is_empty()).collect()
}

/// The answer to `{"type": "map"}`.
pub fn map_json(world: &World, server_name: &str) -> Value {
    let map = &world.traffic.map;
    let mut ids: Vec<i64> = map.segments.values().filter(|s| s.points.len() > 1).map(|s| s.id).collect();
    ids.sort();
    let tracks: Vec<Value> = ids
        .iter()
        .map(|id| {
            let s = &map.segments[id];
            json!([id, round(s.length, 100.0), s.points.iter().map(|p| point(*p)).collect::<Vec<_>>()])
        })
        .collect();

    // platforms where passengers get on: the station's name goes there, not between its sidings
    let public = &world.traffic.layout.passenger_platforms;
    let mut names: Vec<&String> = map.stations.keys().collect();
    names.sort();
    let mut stations = Vec::new();
    for name in names {
        let st = &map.stations[name];
        let mut platforms = Vec::new();
        let (mut all, mut used) = (Vec::new(), Vec::new());
        for p in &st.platforms {
            let ends: Vec<[f64; 2]> = (1..=2)
                .filter_map(|d| p.stop_point(d, None))
                .filter_map(|(seg, dist)| map.position(seg, dist))
                .collect();
            let Some(middle) = mean(&ends) else { continue };
            let is_public = public.contains(&(name.clone(), p.number.clone()));
            all.push(middle);
            if is_public {
                used.push(middle);
            }
            platforms.push(json!([p.number, point(middle), is_public]));
        }
        let Some(at) = mean(&used).or_else(|| mean(&all)) else { continue };
        stations.push(json!({
            "id": name,
            "name": st.name_full.as_deref().unwrap_or(name),
            "at": point(at),
            "public": !used.is_empty(),
            "platforms": platforms,
        }));
    }

    let signals: Vec<Value> = route_signals(map)
        .into_iter()
        .map(|i| {
            let s = &map.signals[i];
            // where it stands, and a point a little further on: the way it faces
            let at = s.segment.and_then(|seg| map.position(seg, s.distance));
            let toward = s.segment.and_then(|seg| {
                let len = map.segments.get(&seg)?.length;
                let (a, b) = if s.distance + 2.0 <= len { (s.distance, s.distance + 2.0) } else { (s.distance - 2.0, s.distance) };
                let (a, b) = (map.position(seg, a)?, map.position(seg, b)?);
                Some((b[1] - a[1]).atan2(b[0] - a[0]))
            });
            json!([s.name.as_deref().unwrap_or(""), at.map(point), toward.map(|a| round(a, 1000.0))])
        })
        .collect();

    json!({
        "type": "map",
        "server": server_name,
        "map": map.map_name,
        "tracks": tracks,
        "stations": stations,
        "signals": signals,
    })
}

// -- the traffic -----------------------------------------------------------------------

fn clock_text(minutes: f64) -> String {
    let m = (minutes.floor() as i64).rem_euclid(1440);
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Minutes behind the timetable right now. `Train::delay` is only set at departures; a
/// train held at a platform or on the line gets later all the time.
fn delay_now(train: &Train, now: f64) -> f64 {
    match train.state {
        State::Dwell if train.parked || train.is_unit() => 0.0,
        State::Dwell => (now - train.depart_at).max(0.0),
        _ => {
            let due = train.leg.as_ref().map(|l| now - train.stop_departure(l.stop)).unwrap_or(f64::MIN);
            train.delay.max(due).max(0.0)
        }
    }
}

/// A train's cars from front to back as created: [car type or null, number].
fn cars_json(cars: &[CarDraw]) -> Vec<Value> {
    let mut kind = None;
    let mut out = Vec::new();
    for c in cars {
        if c.key == "pick" {
            kind = Some(c.value.as_str());
        } else {
            out.push(json!([kind.take(), c.value.trim()]));
        }
    }
    out
}

fn train_json(world: &World, train: &Train, station: &dyn Fn(&str) -> String) -> Value {
    let traffic = &world.traffic;
    let now = world.clock().minutes;
    // the train from front to tail
    let pieces = traffic.router.tail_of(train.front, &train.trail, train.length);
    let total: f64 = pieces.iter().map(|(_, lo, hi)| hi - lo).sum();
    let mut line = Vec::with_capacity(TRAIN_POINTS);
    for k in 0..TRAIN_POINTS {
        let mut back = total * k as f64 / (TRAIN_POINTS - 1) as f64;
        let mut at = None;
        for &(seg, lo, hi) in &pieces {
            at = traffic.map.position(seg, (hi - back).max(lo));
            if back <= hi - lo {
                break;
            }
            back -= hi - lo;
        }
        line.extend(at.map(point));
    }
    let route: Vec<Value> = train
        .reserved
        .iter()
        .filter(|p| p.3 > train.odo) // still ahead of the front
        .map(|&(seg, lo, hi, _)| json!([seg, round(lo, 1.0), round(hi, 1.0)]))
        .collect();
    let trip = train.trip().or(train.chain.last());
    let end = |i: Option<&usize>| {
        trip.zip(i).map(|(t, &i)| station(&t.stops[i].station)).unwrap_or_default()
    };
    // the stop the train stands at or runs to
    let (stop, departs) = match &train.leg {
        Some(l) => (
            json!([station(&train.stop_at(l.stop).station), l.platform]),
            clock_text(if train.state == State::Dwell { train.depart_at } else { train.stop_departure(l.stop) }),
        ),
        None => (Value::Null, String::new()),
    };
    json!({
        "id": train.id,
        // background traffic (in Berlin U2, S-Bahn, tram, depot runs): only the AI drives it
        "background": train.is_hidden(),
        "line": trip.map(|t| t.line.as_str()).unwrap_or(""),
        "service": trip.is_some_and(|t| t.is_service_run),
        "start": trip.map(|t| clock_text(t.departure_time)),
        "from": end(trip.and_then(|t| t.real.first())),
        "to": end(trip.and_then(|t| t.real.last())),
        "atStop": train.state == State::Dwell,
        "stop": stop,
        "departs": departs,
        "doors": train.doors == Doors::Open,
        "speed": (train.speed * 3.6).round(),
        "delay": round(delay_now(train, now), 10.0),
        "blockedBy": train.blocked_by,
        // minutes it has been standing between stops
        "held": match train.state {
            State::Running => train.stopped_since.map(|t| round(now - t, 10.0)),
            _ => None,
        },
        "driver": train.driver,
        "load": train.load.round(),
        "train": train.composition,
        // 0 / empty: unknown (game data without them)
        "course": train.course,
        "cars": cars_json(&train.cars),
        "length": train.length.round(),
        "line_xy": line,
        "route": route,
    })
}

/// The answer to `{"type": "live"}`. `players`: (id, name), by id.
pub fn live_json(world: &World, players: &[(u16, String)]) -> Value {
    let traffic = &world.traffic;
    let clock = world.clock();
    let station = |id: &str| world.station_name(id);
    let trains: Vec<Value> =
        traffic.trains.values().map(|t| train_json(world, t, &station)).collect();

    // signals with a route set, as the players see them: 1 being set, 2 clear
    let index: HashMap<&str, usize> = route_signals(&traffic.map)
        .into_iter()
        .enumerate()
        .map(|(n, i)| (traffic.map.signals[i].id.as_str(), n))
        .collect();
    let signals: Vec<Value> = traffic
        .trains
        .values()
        .flat_map(|t| t.signal_routes.iter().filter(|e| e.odo > t.odo))
        .filter_map(|e| Some(json!([index.get(e.signal.as_str())?, if e.clear_at <= clock.minutes { 2 } else { 1 }])))
        .collect();

    json!({
        "type": "live",
        "date": crate::dates::iso(clock.unix_day()),
        "minute": round(clock.minute_of_day(), 1000.0),
        "timescale": clock.timescale,
        "weather": weather_name(world.weather),
        "players": players.iter().map(|(id, name)| json!([id, name])).collect::<Vec<_>>(),
        "trains": trains,
        "signals": signals,
    })
}

// -- one player -------------------------------------------------------------------------

// `station_at` is from PaiinzZ's fork.

/// m: how far from the middle of a platform's track a player still counts as at the station
const AT_STATION: f64 = 60.0;

fn distance_to_line(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let length = d[0] * d[0] + d[1] * d[1];
    let t = if length > 0.0 { (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / length).clamp(0.0, 1.0) } else { 0.0 };
    (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1])
}

/// The station a player at `p` (map coordinates) is at: the nearest passengers' platform.
fn station_at(world: &World, p: [f64; 2]) -> Option<&String> {
    let map = &world.traffic.map;
    let public = &world.traffic.layout.passenger_platforms;
    let mut best: Option<(f64, &String)> = None;
    for (name, station) in &map.stations {
        for platform in station.platforms.iter().filter(|q| public.contains(&(name.clone(), q.number.clone()))) {
            let ends: Vec<[f64; 2]> =
                (1..=2).filter_map(|d| platform.stop_point(d, None)).filter_map(|(seg, dist)| map.position(seg, dist)).collect();
            let (Some(&a), Some(&b)) = (ends.first(), ends.last()) else { continue };
            let d = distance_to_line(p, a, b);
            if d <= AT_STATION && best.is_none_or(|(least, _)| d < least) {
                best = Some((d, name));
            }
        }
    }
    best.map(|(_, name)| name)
}

/// The train's type as the game names it, "" if the game data doesn't say. A repaint the data
/// doesn't know is named like the composition it replaces.
fn type_title<'a>(world: &'a World, train: &Train) -> &'a str {
    let known = &world.traffic.data.compositions;
    [&train.composition, &train.base_composition].into_iter().find_map(|c| known.get(c)?.title.as_deref()).unwrap_or("")
}

/// The "you" of an info answer, for the launcher's Discord presence: what one player does.
/// `{"driving": {...}}`, `{"riding": true}` in a train, `{"station": name}` on foot at one,
/// `{"onFoot": true}` on foot elsewhere, `{}` if nothing says where (the map is loading).
pub fn player_json(world: &World, player: u16, place: Option<Place>) -> Value {
    if let Some(train) = world.traffic.trains.values().find(|t| t.driver == Some(player)) {
        let trip = train.trip().or(train.chain.last());
        let to = trip.and_then(|t| t.real.last().map(|&i| world.station_name(&t.stops[i].station)));
        return json!({"driving": {
            "line": trip.map(|t| t.line.as_str()).unwrap_or(""),
            "to": to,
            // the stop it stands at or runs to
            "next": train.stop().map(|s| world.station_name(&s.station)),
            "atStation": train.state == State::Dwell,
            "delay": round(delay_now(train, world.clock().minutes), 10.0),
            "type": type_title(world, train),
            "course": train.course,
        }});
    }
    match place {
        Some(p) if p.train_id.is_some() => json!({"riding": true}),
        Some(p) => match station_at(world, [p.at[0], p.at[1]]) {
            Some(station) => json!({"station": world.station_name(station)}),
            None => json!({"onFoot": true}),
        },
        None => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests() {
        assert!(wants_websocket("GET / HTTP/1.1\r\nHost: x\r\nupgrade: WebSocket\r\n\r\n"));
        assert!(!wants_websocket("GET /?upgrade:websocket HTTP/1.1\r\nHost: x\r\n\r\n"));
        assert_eq!(respond("GET / HTTP/1.1", true).2, PAGE);
        assert_eq!(respond("GET /?x=1 HTTP/1.1", true).0, "200 OK");
        assert!(respond("GET / HTTP/1.1", false).0.starts_with("404"));
        assert!(respond("GET /mp-server.toml HTTP/1.1", true).0.starts_with("404"));
        assert!(respond("POST / HTTP/1.1", true).0.starts_with("405"));
        assert!(respond("", true).0.starts_with("405"));
    }
}
