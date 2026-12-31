//! Doors, windows and seats of a train the player doesn't drive (PLAYER_USE -> TRAIN_USE): what
//! is passed on and to whom, what is refused, and how many a second. On a made-up line whose
//! track runs along the x axis at height 10:
//!
//!   A (aim at 300)   segment 1 (0 to 400 m)
//!   B (aim at 500)   segment 2 (400 to 1400 m)

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use mp_proto::{decode, encode, msg, unframe, Data, Val, PROTOCOL_VERSION};
use mp_server::avatars::Place;
use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::moderation::Rules;
use mp_server::server::{serve, Config};
use mp_server::world::traffic::{Doors, State};
use mp_server::world::{Out, World, TICK};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

const DRIVER: u16 = 7;
const PASSENGER: u16 = 8;
/// minutes: departure at A
const START: f64 = 600.0;

const DOOR: i64 = 1;
const WINDOW: i64 = 2;
const SEAT: i64 = 3;
const CAB_DOOR: i64 = 4;

struct Test {
    w: World,
    now: Instant,
    train: u16,
}

impl Test {
    /// A train of 100 m stands at A with open doors: from 200 to 300 m.
    fn new() -> Test {
        let line = |from: f64, to: f64| json!([[from, 0.0, 10.0], [(from + to) / 2.0, 0.0, 10.0], [to, 0.0, 10.0]]);
        let platform = |segment: i64, aim: f64| json!([{ "number": 1, "segments": [segment], "aimSegments": [segment], "aimDistances": [aim] }]);
        let limits = json!({ "SpeedLimit": { "start": 70 }, "OperationMode": { "start": 2 } });
        let map = json!({ "format": "SWS2_Multiplayer.map", "version": 1, "mapName": "Line", "signals": [], "switchStates": {},
            "segments": [
                { "id": 1, "length": 400.0, "reverse": 11, "next": [2], "channels": limits, "points": line(0.0, 400.0) },
                { "id": 2, "length": 1000.0, "reverse": 12, "next": [], "channels": limits, "points": line(400.0, 1400.0) },
                { "id": 11, "length": 400.0, "reverse": 1, "next": [], "channels": limits },
                { "id": 12, "length": 1000.0, "reverse": 2, "next": [11], "channels": limits }],
            "stations": [{ "nameShort": "A", "platforms": platform(1, 300.0) }, { "nameShort": "B", "platforms": platform(2, 500.0) }] });
        let map = MapData::from_value(&map, "test".into()).unwrap();
        let stop = |station: &str, departure: f64| json!({ "station": { "$station": station }, "platform": 1, "departure": departure });
        let data = json!({ "format": "SWS2_Multiplayer.gamedata", "version": 1, "mapName": "Line",
            "timetables": { "1": { "line": "U9", "departureTime": START, "trainCompositions": { "T": 1 }, "stops": [stop("A", 0.0), stop("B", 3.0)] } },
            "stations": { "A": { "nameFull": "Anfang" }, "B": { "nameFull": "Bahnhof" } },
            "compositions": { "T": { "length": 100.0, "vmax": 70, "title": "T / 1" } } });
        let mut data = GameData::from_value(&data, "test".into()).unwrap();
        let off = data.mark_off_map(&map);
        assert!(off.is_empty(), "{off:?}");
        let mut w = World::new(Arc::new(map), Arc::new(data), off, 20_000, START - 3.0, 1.0, 3, 1);
        let trip = w.traffic.data.timetables[&1].clone();
        let train = w.traffic.run_only(vec![trip], 0, 0);
        let mut t = Test { now: w.server_start(), w, train };
        t.until(|t| t.w.traffic.trains.get(&t.train).is_some_and(|tr| tr.state == State::Dwell && tr.doors == Doors::Open));
        assert_eq!(t.w.traffic.trains[&train].front, (1, 300.0));
        t
    }

    fn until(&mut self, done: impl Fn(&Test) -> bool) -> Vec<Out> {
        let mut out = Vec::new();
        for _ in 0..3000 {
            if done(self) {
                return out;
            }
            self.now += Duration::from_secs_f64(TICK);
            out.extend(self.w.update(self.now).unwrap_or_default());
        }
        panic!("never: {}", self.w.train_list());
    }

    fn uses(&mut self, player: u16, thing: [i64; 5], place: Option<Place>) -> Vec<Out> {
        self.w.player_use(player, &request(self.train, thing), place)
    }

    /// The driver's doors: car 1 with the left side unlocked, car 2 with none.
    fn unlock(&mut self, seq: i64, left: bool) {
        let car = |unlocked: i64| Data::new().with("unlocked", unlocked).with("left", 0).with("right", 0);
        let d = Data::new().with("trainId", self.train).with("seq", seq).with("segment", 1).with("distance", 300.0);
        assert_eq!(self.w.player_doors(DRIVER, &d.with("cars", Val::List(vec![car(left as i64), car(0)]))).len(), 1);
    }

    fn welcomed(&self) -> Vec<[i64; 5]> {
        self.w.welcome().iter().filter(|o| o.t == msg::TRAIN_USE).map(|o| thing(&o.data)).collect()
    }
}

/// [kind, car, side, index, state]
fn request(train: u16, [kind, car, side, index, state]: [i64; 5]) -> Data {
    Data::new().with("trainId", train).with("kind", kind).with("car", car).with("side", side).with("index", index).with("state", state)
}

fn thing(d: &Data) -> [i64; 5] {
    ["kind", "car", "side", "index", "state"].map(|n| d.int(n))
}

fn on_foot(x: f64, y: f64, z: f64) -> Option<Place> {
    Some(Place { train_id: None, at: [x, y, z] })
}

fn riding(train: u16) -> Option<Place> {
    Some(Place { train_id: Some(train), at: [0.0; 3] })
}

#[test]
fn a_drivers_train() {
    let mut t = Test::new();
    assert!(t.w.request_takeover(DRIVER, t.train).0);
    let aboard = riding(t.train);
    let (door, window, seat) = ([DOOR, 1, 1, 2, 1], [WINDOW, 2, 0, 4, 2], [SEAT, 2, 0, 1, 1]);
    assert!(t.uses(PASSENGER, door, aboard).is_empty(), "the driver hasn't said that a side is unlocked");

    t.unlock(1, true);
    for wanted in [door, [DOOR, 1, 1, 2, 0], window, [WINDOW, 2, 0, 4, 1], seat] {
        let out = t.uses(PASSENGER, wanted, aboard);
        assert!(out.len() == 1 && out[0].t == msg::TRAIN_USE && out[0].reliable, "{wanted:?}");
        assert_eq!(out[0].to, Some(vec![DRIVER]), "only the driver's game does it");
        assert_eq!((out[0].data.int("trainId"), thing(&out[0].data)), (t.train as i64, wanted));
    }

    assert!(t.uses(PASSENGER, [DOOR, 1, 2, 2, 1], aboard).is_empty(), "the other side is locked");
    assert!(t.uses(PASSENGER, [DOOR, 2, 1, 2, 1], aboard).is_empty(), "another car, locked");
    assert!(t.uses(PASSENGER, [DOOR, 3, 1, 2, 1], aboard).is_empty(), "no such car");
    assert!(t.uses(DRIVER, window, aboard).is_empty(), "the driver doesn't have to ask");
    t.unlock(2, false);
    assert!(t.uses(PASSENGER, door, aboard).is_empty(), "locked to leave: nobody opens it again");
    assert!(t.uses(PASSENGER, [DOOR, 1, 1, 2, 0], aboard).is_empty());
    assert_eq!(t.uses(PASSENGER, window, aboard).len(), 1, "a window at any time");
    assert!(t.welcomed().is_empty(), "the driver's client reports windows itself");
}

#[test]
fn only_what_is_on_the_list() {
    let mut t = Test::new();
    let aboard = riding(t.train);
    for wrong in [
        [0, 1, 0, 1, 1],
        [5, 1, 0, 1, 1],
        [CAB_DOOR, 1, 0, 1, 0],
        [CAB_DOOR, 1, 0, 33, 2],
        [255, 1, 1, 1, 1],
        [DOOR, 0, 1, 1, 1],
        [DOOR, 33, 1, 1, 1],
        [DOOR, 1, 0, 1, 1],
        [DOOR, 1, 3, 1, 1],
        [DOOR, 1, 1, 0, 1],
        [DOOR, 1, 1, 1, 2],
        [WINDOW, 1, 0, 33, 2],
        [WINDOW, 1, 0, 1, 0],
        [WINDOW, 1, 0, 1, 200],
        [SEAT, 1, 0, 1, 9],
    ] {
        assert!(t.uses(PASSENGER, wrong, aboard).is_empty(), "{wrong:?}");
    }
    assert!(t.w.player_use(PASSENGER, &request(999, [WINDOW, 1, 0, 1, 2]), riding(999)).is_empty(), "no such train");
    assert!(t.welcomed().is_empty(), "nothing refused is kept");
}

#[test]
fn only_at_the_train() {
    let mut t = Test::new();
    let window = [WINDOW, 1, 0, 4, 2];
    for (place, near, what) in [
        (riding(t.train), true, "in it"),
        (on_foot(250.0, 3.0, 11.0), true, "on the platform"),
        (on_foot(250.0, -3.0, 11.0), true, "on the other side"),
        (on_foot(305.0, 3.0, 11.0), true, "at its front"),
        (None, false, "no place"),
        (riding(t.train + 1), false, "in another train"),
        (on_foot(250.0, 12.0, 11.0), false, "at the next track"),
        (on_foot(320.0, 0.0, 11.0), false, "ahead of it"),
        (on_foot(180.0, 0.0, 11.0), false, "behind it"),
        (on_foot(250.0, 3.0, 17.0), false, "on the level above"),
    ] {
        assert_eq!(t.uses(PASSENGER, window, place).len(), near as usize, "{what}");
    }
    // the train's own report of the place counts, also where the track is only known the other way
    let map = t.w.traffic.map.clone();
    assert!(map.is_near(11, 100.0, 200.0, [250.0, 3.0, 11.0], 8.0, 5.0) && !map.is_near(11, 100.0, 200.0, [150.0, 3.0, 11.0], 8.0, 5.0));
    assert!(!map.is_near(99, 0.0, 10.0, [0.0; 3], 8.0, 5.0));
}

#[test]
fn a_train_nobody_drives() {
    let mut t = Test::new();
    let aboard = riding(t.train);
    let (door, window, seat) = ([DOOR, 1, 2, 3, 1], [WINDOW, 1, 0, 4, 2], [SEAT, 2, 0, 1, 1]);
    for wanted in [door, window, seat] {
        let out = t.uses(PASSENGER, wanted, aboard);
        assert!(out.len() == 1 && out[0].t == msg::TRAIN_USE && out[0].reliable && out[0].to.is_none(), "to everyone: {wanted:?}");
        assert_eq!(thing(&out[0].data), wanted);
    }
    assert_eq!(t.welcomed(), vec![window, seat], "who joins later sees windows and seats, not a door's moment");
    t.uses(PASSENGER, [SEAT, 2, 0, 1, 0], aboard);
    assert_eq!(t.welcomed(), vec![window], "folded again");

    // a player takes over: their client reports the windows from now on
    assert!(t.w.request_takeover(DRIVER, t.train).0);
    assert!(t.welcomed().is_empty());
    let entry = |car: i64, key: &str, num: f64| Data::new().with("car", car).with("key", key).with("num", num).with("text", "");
    let entries = vec![entry(1, "d4", 1.0), entry(1, "d5", 2.0), entry(1, "hF1", 3.0)];
    t.w.player_vehicle(DRIVER, &Data::new().with("trainId", t.train).with("level", 1).with("entries", Val::List(entries)));
    let (ok, out) = t.w.hand_back(Some(DRIVER), t.train);
    let control = out.iter().position(|o| o.t == msg::TRAIN_CONTROL).unwrap();
    let kept: Vec<_> = out[control..].iter().filter(|o| o.t == msg::TRAIN_USE).map(|o| thing(&o.data)).collect();
    assert!(ok && kept == vec![[WINDOW, 1, 0, 5, 2]], "handed back: the open window stays open, told after who drives: {kept:?}");
    assert_eq!(t.welcomed(), kept);
}

/// The way into the cab: anybody's while nobody drives, closed when the train departs.
#[test]
fn a_cabs_door() {
    let mut t = Test::new();
    let (aboard, open, window) = (riding(t.train), [CAB_DOOR, 1, 0, 2, 2], [WINDOW, 1, 0, 4, 2]);
    let out = t.uses(PASSENGER, open, aboard);
    assert!(out.len() == 1 && out[0].to.is_none() && thing(&out[0].data) == open, "everybody sees it");
    t.uses(PASSENGER, window, aboard);
    t.now += Duration::from_secs(2);
    t.w.update(t.now);
    assert_eq!(t.welcomed(), vec![window, open], "also who joins while it stands");

    t.until(|t| t.w.traffic.trains[&t.train].speed > 1.0);
    assert_eq!(t.welcomed(), vec![window], "departed: closed; the window isn't a cab's");
    assert_eq!(t.uses(PASSENGER, open, aboard).len(), 1, "somebody in the cab gets out");

    let mut t = Test::new();
    assert!(t.w.request_takeover(DRIVER, t.train).0);
    assert!(t.uses(PASSENGER, open, aboard).is_empty(), "a player drives: theirs alone");
}

/// Somebody asks for a door all the time: the train leaves as if nobody did.
#[test]
fn nobody_holds_a_train() {
    let leaves = |asking: bool| {
        let mut t = Test::new();
        let mut passed = 0;
        let aboard = riding(t.train);
        while t.w.traffic.trains[&t.train].speed <= 0.0 {
            if asking {
                let open = t.w.traffic.trains[&t.train].doors == Doors::Open;
                let out = t.uses(PASSENGER, [DOOR, 1, 1, 1, 1], aboard);
                assert_eq!(out.len(), open as usize, "only while the AI has the doors open");
                passed += out.len();
            }
            t.now += Duration::from_secs_f64(TICK);
            t.w.update(t.now);
        }
        (t.w.clock().minute_of_day(), passed)
    };
    let (alone, asked) = (leaves(false), leaves(true));
    assert!(asked.1 > 100, "{asked:?}");
    assert!((alone.0 - asked.0).abs() < 1e-6, "{alone:?} {asked:?}");
    assert!(alone.0 >= START && alone.0 < START + 1.0, "{alone:?}");
}

// -- over a connection --------------------------------------------------------------------

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Connects, also to a server that was only just started and doesn't listen yet.
async fn connect(url: &str) -> Socket {
    let mut tries = 0;
    loop {
        match tokio_tungstenite::connect_async(url).await {
            Ok((ws, _)) => return ws,
            Err(e) if tries > 100 => panic!("no server at {url}: {e}"),
            Err(_) => tries += 1,
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct Client {
    ws: Socket,
    seq: u16,
    /// reliable messages that came in: sent again when the answer was late
    seen: HashSet<u16>,
}

impl Client {
    async fn join(url: &str, nonce: i64) -> Client {
        let mut c = Client { ws: connect(url).await, seq: 0, seen: HashSet::new() };
        let d = Data::new().with("nonce", nonce).with("version", PROTOCOL_VERSION).with("playerName", "Carl").with("mapName", "");
        c.send(msg::JOIN_REQUEST, d.with("modVersion", "1.0").with("mapCheck", ""), false).await;
        c.send(msg::PLAYER_KEY, Data::new().with("key", "0123456789abcdef0123456789abcdef"), true).await;
        c
    }

    async fn send(&mut self, t: u8, d: Data, reliable: bool) {
        let seq = reliable.then_some(self.seq);
        self.seq += reliable as u16;
        self.ws.send(Message::Binary(encode(t, &d, seq).unwrap().into())).await.unwrap();
    }

    /// Reads for `seconds`; the TRAIN_USE that came in then.
    async fn uses(&mut self, seconds: f64) -> usize {
        self.read(seconds).await.iter().filter(|(t, _)| *t == msg::TRAIN_USE).count()
    }

    /// Reads for `seconds`; the reliable messages that came in then.
    async fn read(&mut self, seconds: f64) -> Vec<(u8, Data)> {
        let mut new = Vec::new();
        let wait = tokio::time::sleep(Duration::from_secs_f64(seconds));
        tokio::pin!(wait);
        loop {
            let m = tokio::select! {
                () = &mut wait => break,
                m = self.ws.next() => m,
            };
            let Message::Binary(b) = m.expect("still connected").unwrap() else { continue };
            let (t, seq, data) = decode(unframe(&b).unwrap()).unwrap();
            if let Some(seq) = seq {
                self.send(msg::ACK, Data::new().with("seq", seq), false).await;
                if self.seen.insert(seq) {
                    new.push((t, data));
                }
            }
        }
        new
    }

    async fn state(&mut self, state: i64) {
        self.send(msg::PLAYER_STATE, Data::new().with("state", state), true).await;
    }

    /// Asks for a train: None: yes, or why not.
    async fn take_over(&mut self, train: u16) -> Option<String> {
        self.send(msg::TAKEOVER_REQUEST, Data::new().with("trainId", train), true).await;
        let reply = self.read(0.5).await.into_iter().find(|(t, _)| *t == msg::TAKEOVER_REPLY).expect("an answer").1;
        (reply.int("ok") != 1).then(|| reply.str("reason").to_string())
    }
}

/// A server with the train of `t`: its address.
fn serve_train(t: Test) -> (String, u16) {
    let (train, ws_port) = (t.train, std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port());
    let cfg = Config {
        name: "Uses".into(),
        bind: "127.0.0.1".into(),
        port: std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(),
        ws_port,
        max_players: 4,
        rules: Rules::default(),
        map_name: String::new(),
        password: None,
        web_map: false,
        trusted_proxies: Default::default(),
        min_mod_version: "0.9.0".into(),
        map_check: None,
        mods: vec![],
    };
    tokio::spawn(async move { serve(cfg, Some(t.w)).await.unwrap() });
    (format!("ws://127.0.0.1:{ws_port}"), train)
}

/// The launcher's Discord presence: an info query with the player's key says what that player
/// does, one without it says nothing about anybody.
#[tokio::test]
async fn what_a_player_does_is_told_to_who_has_the_key() {
    async fn info(url: &str, key: Option<&str>) -> serde_json::Value {
        let mut ws = connect(url).await;
        let mut request = json!({"type": "info"});
        if let Some(key) = key {
            request["key"] = key.into();
        }
        ws.send(Message::Text(request.to_string().into())).await.unwrap();
        let Some(Ok(Message::Text(answer))) = ws.next().await else { panic!("no answer") };
        serde_json::from_str(&answer).unwrap()
    }

    let (url, train) = serve_train(Test::new());
    let key = Some("0123456789ABCDEF0123456789abcdef");
    assert!(info(&url, key).await["you"].is_null(), "not on the server yet");

    let mut player = Client::join(&url, 1).await;
    player.read(0.3).await;
    assert!(info(&url, None).await.get("you").is_none());
    assert!(info(&url, Some("ffffffffffffffffffffffffffffffff")).await["you"].is_null());
    assert_eq!(info(&url, key).await["you"], json!({}), "on the server, nowhere to name");

    let avatar = |seq: i64, state: i64, x: f64| {
        let d = Data::new().with("seq", seq).with("state", state).with("x", x).with("y", 3.0).with("z", 11.0).with("yaw", 0.0).with("speed", 0.0);
        let d = d.with("trainId", if state > 1 { train as i64 } else { 0 }).with("car", 0).with("segment", 0).with("distance", 0.0);
        d.with("lx", 0.0).with("ly", 0.0).with("lz", 0.0).with("lyaw", 0.0)
    };
    for (seq, state, x, you, what) in [
        (1, 1, 9000.0, json!({"onFoot": true}), "on foot, far from any platform"),
        (2, 2, 310.0, json!({"riding": true}), "in a train"),
        (3, 1, 310.0, json!({"station": "A"}), "on foot at A"),
    ] {
        player.send(msg::PLAYER_AVATAR, avatar(seq, state, x), false).await;
        player.read(0.3).await;
        assert_eq!(info(&url, key).await["you"], you, "{what}");
    }

    assert_eq!(player.take_over(train).await, None);
    let you = info(&url, key).await["you"].clone();
    let driving = &you["driving"];
    assert_eq!((&driving["to"], &driving["next"], &driving["atStation"]), (&json!("B"), &json!("A"), &json!(true)), "{you}");
    assert_eq!(driving["type"], "T / 1", "{you}");
    assert!(driving["line"].is_string() && driving["delay"].is_number() && driving["course"].is_number(), "{you}");
}

/// Whose map is loading may be silent for long, so they can do nothing with the trains; and who
/// drives can't get that long time by saying that it loads.
#[tokio::test]
async fn nothing_while_loading() {
    let (url, train) = serve_train(Test::new());
    let (mut loads, mut sees) = (Client::join(&url, 1).await, Client::join(&url, 2).await);
    loads.state(1).await;
    let aboard = Data::new().with("seq", 1).with("state", 1).with("x", 250.0).with("y", 3.0).with("z", 11.0).with("yaw", 0.0).with("speed", 0.0);
    let aboard = aboard.with("trainId", 0).with("car", 0).with("segment", 0).with("distance", 0.0);
    loads.send(msg::PLAYER_AVATAR, aboard.with("lx", 0.0).with("ly", 0.0).with("lz", 0.0).with("lyaw", 0.0), false).await;
    let window = request(train, [WINDOW, 1, 0, 4, 2]);
    loads.send(msg::PLAYER_USE, window.clone(), true).await;
    assert_eq!(sees.uses(0.5).await, 0, "no window");
    assert_eq!(loads.take_over(train).await.as_deref(), Some("your map is still loading"));

    loads.state(0).await;
    loads.send(msg::PLAYER_USE, window, true).await;
    assert_eq!(sees.uses(0.5).await, 1, "loaded: a window");
    assert_eq!(loads.take_over(train).await, None, "and the train");

    // says that it loads, and is gone: the train is back after 10 s, not after two minutes
    loads.state(1).await;
    sees.read(0.5).await;
    let gone = Instant::now();
    let back = loop {
        sees.send(msg::ACK, Data::new().with("seq", 1), false).await; // still there
        let news = sees.read(0.5).await;
        if news.iter().any(|(t, d)| *t == msg::TRAIN_CONTROL && d.int("trainId") == train as i64 && d.int("playerId") == 0) {
            break gone.elapsed().as_secs_f64();
        }
        assert!(gone.elapsed().as_secs_f64() < 15.0, "still theirs");
    };
    assert!(back > 7.0, "after {back} s");
}

#[tokio::test]
async fn requests_are_limited() {
    let (url, train) = serve_train(Test::new());
    let (mut asks, mut sees) = (Client::join(&url, 1).await, Client::join(&url, 2).await);
    asks.uses(0.3).await;

    // no avatar yet: the server doesn't know where the player is
    let window = |state: i64| request(train, [WINDOW, 1, 0, 4, state]);
    asks.send(msg::PLAYER_USE, window(2), true).await;
    assert_eq!(sees.uses(0.5).await, 0, "nowhere: refused");

    let avatar = |seq: i64, x: f64| {
        let d = Data::new().with("seq", seq).with("state", 1).with("x", x).with("y", 3.0).with("z", 11.0).with("yaw", 0.0).with("speed", 0.0);
        let d = d.with("trainId", 0).with("car", 0).with("segment", 0).with("distance", 0.0);
        d.with("lx", 0.0).with("ly", 0.0).with("lz", 0.0).with("lyaw", 0.0)
    };
    asks.send(msg::PLAYER_AVATAR, avatar(1, 1000.0), false).await;
    asks.send(msg::PLAYER_USE, window(2), true).await;
    assert_eq!(sees.uses(0.5).await, 0, "700 m away: refused");
    asks.send(msg::PLAYER_AVATAR, avatar(2, 250.0), false).await;
    asks.send(msg::PLAYER_USE, window(2), true).await;
    assert_eq!((asks.uses(0.5).await, sees.uses(0.1).await), (1, 1), "at the train: everybody hears of it, the player too");

    // a click machine: ten at once and one more a second, the rest is dropped and nobody is cut off
    for i in 0..200 {
        asks.send(msg::PLAYER_USE, window(1 + i % 2), true).await;
    }
    let n = sees.uses(1.0).await;
    assert!((7..=11).contains(&n), "{n} of 200 passed on");
    assert!(asks.uses(1.5).await <= 14, "the player is still there");
    sees.uses(0.1).await;
    asks.send(msg::PLAYER_USE, window(2), true).await;
    assert_eq!(sees.uses(0.5).await, 1, "a little later again");
}
