//! Players: discovery, join, heartbeat, reliable channel, player list, chat, train
//! takeover.
//!
//! Transports:
//! - UDP (default port 47820): the game itself, on the same LAN. The game broadcasts
//!   DISCOVER to the server port and talks to the address that answers.
//! - WebSocket (TCP, default port 47820): `mp-relay` on a player's PC. Every binary
//!   message is exactly one datagram, length prefix included; the relay passes the game's
//!   datagrams through untouched. One WebSocket connection per game.
//!
//! Both end up as the same peers here (`PeerAddr`); the protocol is the same, including
//! the reliable channel (the relay's UDP leg to the game may still lose datagrams).
//!
//! Launcher queries: a WebSocket text message is a JSON request, answered with one JSON
//! text message on the same connection (`{"type": "info"}`: server, map, players, world
//! time, trains). A connection may use both kinds of messages. The server never hands out
//! the mod: players install its pak from the GitHub releases.
//!
//! Browsers: a plain HTTP request on the WebSocket port gets the live map's page, which
//! asks with `{"type": "map"}` and `{"type": "live"}` (see `web`; only with web_map).
//!
//! Password (config file): a WebSocket connection must log in first (`challenge` and
//! `auth` requests, see mp_proto::auth) before the server takes its datagrams
//! or shows the live map; `info` stays open and says `"password": true`. A connection that sends
//! datagrams without logging in gets `{"type": "error"}` and is closed. Over UDP only the
//! game on the server's own PC gets through (its broadcast comes from one of this PC's
//! addresses, not loopback); LAN players use the launcher.
//!
//! Moderation (see `moderation`): the console can kick and ban players; one connection may
//! only send so much, and players who keep leaving trains standing lose them.
//!
//! All state lives in one task: the socket tasks and the console send `Event`s to it.

mod conduct;
mod console;
mod messages;
mod meter;
mod net;
mod websocket;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mp_proto::{encode, msg, Data, PROTOCOL_VERSION};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message;

use crate::avatars::{self, Avatars};
use crate::mapcheck::MapCheck;
use crate::moderation::{Bans, Bucket, PasswordLock, RefusedSenders, Rules, Strikes, STRIKE_PAUSE};
use crate::proxy::{Origin, TrustedProxies};
use crate::world::states::Viewer;
use crate::world::World;

use console::{spawn_console, HELP};
use meter::Meter;
use net::{is_silent, recv_udp, resend_after};
use websocket::accept_ws;

/// until an unacknowledged message is sent again: before the ping is known, and the limits
pub const RESEND_INTERVAL: f64 = 0.25;
pub const RESEND_MIN: f64 = 0.1;
pub const RESEND_MAX: f64 = 1.0;
/// resends to a player nothing is heard of, then only the oldest message is sent again
pub const SILENT_AFTER: u32 = 3;
/// WebSocket messages waiting for a slow connection: with more, positions are left out until
/// it has caught up (they would arrive late, the next ones are better)
pub const WS_BACKLOG: usize = 64;
pub const RELIABLE_WINDOW: i32 = 1024;
pub const TIMEOUT: f64 = 10.0;
pub use mp_proto::LOADING_TIMEOUT; // a client loading the map sends nothing for a while
pub const MAX_NAME_LENGTH: usize = 32;
pub const MAX_CHAT_LENGTH: usize = 200;
const STEP: Duration = Duration::from_millis(50);
/// waiting messages with which a connection is given up
const WS_LOST: usize = 20_000;
/// A player whose oldest message is still not acknowledged after so many seconds in which they
/// were heard of, or with so many waiting, doesn't get what they are sent. Silence doesn't
/// count: a game that loads the map stands still, and acknowledges everything afterwards.
const UNCONFIRMED: Duration = Duration::from_secs(30);
const UNCONFIRMED_MESSAGES: usize = 20_000;
/// longest pause between two datagrams that counts as being heard of (a game pings every second)
const HEARD_GAP: Duration = Duration::from_secs(2);
/// Limits as (per second, at once). A driving player sends about 40 datagrams a second, and
/// acknowledges some hundred messages at once after joining: a connection beyond this is closed.
const LIMIT_DATAGRAMS: (f64, f64) = (500.0, 5000.0);
const LIMIT_QUERIES: (f64, f64) = (10.0, 30.0);
/// The rest is only ignored where it is too much.
const LIMIT_JOINS: (f64, f64) = (0.2, 10.0);
/// All UDP senders together: their addresses can be faked, and everyone who joins is sent the
/// world until they time out.
const LIMIT_UDP_JOINS: (f64, f64) = (0.5, 10.0);
const LIMIT_CHAT: (f64, f64) = (0.5, 12.0);
const LIMIT_TAKEOVERS: (f64, f64) = (0.5, 6.0);
/// changes of the character, and of loading or playing: everybody else or the log gets them
const LIMIT_CHANGES: (f64, f64) = (0.5, 10.0);
/// doors, windows and seats of trains the player doesn't drive
const LIMIT_USES: (f64, f64) = (1.0, 10.0);

fn bucket((rate, burst): (f64, f64)) -> Bucket {
    Bucket::new(rate, burst)
}

pub fn log(text: impl AsRef<str>) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", text.as_ref());
    let _ = out.flush();
}

pub fn sanitize(text: &str, max_length: usize) -> String {
    text.chars().map(|c| if (c as u32) < 32 { ' ' } else { c }).take(max_length).collect()
}

/// Where a player is: a UDP address, or a WebSocket connection (through mp-relay).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PeerAddr {
    Udp(SocketAddr),
    Ws(u64),
}

/// Something for the server task.
pub enum Event {
    /// a datagram (length prefix included) from a player
    Datagram(PeerAddr, Vec<u8>),
    WsOpen(u64, WsPeer),
    /// a launcher query (JSON)
    WsText(u64, String),
    WsClosed(u64),
    Console(String),
    Quit,
}

/// The server's end of a WebSocket connection.
pub struct WsPeer {
    tx: UnboundedSender<Message>,
    from: Origin,
    /// messages in `tx` that are not written to the connection yet
    queued: Arc<AtomicUsize>,
    joins: Bucket,
}

impl WsPeer {
    fn send(&self, m: Message) -> Result<(), String> {
        self.queued.fetch_add(1, Ordering::Relaxed);
        self.tx.send(m).map_err(|_| "connection closed".to_string())
    }
}

/// A reliable message until its ACK.
struct Pending {
    t: u8,
    data: Data,
    sent: Instant,
    tries: u32,
    /// the player's `heard` when it was sent first
    heard: Duration,
}

#[derive(Default)]
struct Channel {
    next_send: u16,
    next_recv: u16,
    pending: BTreeMap<u16, Pending>,
    held: HashMap<u16, (u8, Data)>,
}

impl Channel {
    /// Too much, or for too long, without an ACK? `heard`: the player's.
    fn is_unconfirmed(&self, heard: Duration) -> bool {
        self.pending.len() > UNCONFIRMED_MESSAGES || self.pending.values().any(|m| heard.saturating_sub(m.heard) > UNCONFIRMED)
    }
}

struct Peer {
    addr: PeerAddr,
    id: u16,
    name: String,
    nonce: i64,
    last_recv: Instant,
    /// how long they were heard of altogether, without the silences
    heard: Duration,
    rtt: i64,
    loading: bool,
    /// when the player last did something (their game says so, see MP_Activity.lua)
    active: Instant,
    /// was asked whether they are there, until they do something
    afk_warned: bool,
    chats: Bucket,
    /// was told that it writes too much, until it may write again
    chat_warned: bool,
    takeovers: Bucket,
    changes: Bucket,
    uses: Bucket,
    /// the key the player's mod saves (PLAYER_KEY), None: an older mod
    key: Option<String>,
}

#[derive(Default, Debug)]
struct Stats {
    sent: u64,
    received: u64,
    resent: u64,
    errors: u64,
    /// positions left out for slow connections
    skipped: u64,
}

pub struct Config {
    pub name: String,
    pub bind: String,
    pub port: u16,
    /// 0: no WebSocket listener
    pub ws_port: u16,
    pub max_players: usize,
    /// about players who disturb others
    pub rules: Rules,
    pub map_name: String,
    /// players must log in with it (None: open server)
    pub password: Option<String>,
    /// serve the live map (see `web`) on the WebSocket port
    pub web_map: bool,
    /// reverse proxies that say whom they pass on
    pub trusted_proxies: TrustedProxies,
    /// players with an older mod are turned down
    pub min_mod_version: String,
    /// what the players' map must be like
    pub map_check: Option<MapCheck>,
    /// the mods players need, in these versions
    pub mods: Vec<mp_proto::mods::Wanted>,
}

/// What a WebSocket connection has shown: the password, the mods.
#[derive(Default)]
struct WsAuth {
    /// the challenge sent, until it is answered
    nonce: Option<String>,
    ok: bool,
    /// the player's mods (servers that need some): why they don't match; None: not said yet
    mods: Option<Result<(), String>>,
}

pub struct Server {
    cfg: Config,
    udp: Arc<UdpSocket>,
    ws: HashMap<u64, WsPeer>,
    ws_auth: HashMap<u64, WsAuth>,
    password_lock: PasswordLock,
    bans: Bans,
    strikes: Strikes,
    /// offences when driving, counted like strikes: too many, and the player is removed
    driving: Strikes,
    /// UDP senders turned away (password)
    udp_refused: RefusedSenders,
    udp_joins: Bucket,
    /// this PC's addresses (password: the only UDP senders let in), and when last read
    own_addresses: (HashSet<IpAddr>, Option<Instant>),
    peers: HashMap<PeerAddr, Peer>,
    channels: HashMap<PeerAddr, Channel>,
    next_player_id: u16,
    stats: Stats,
    meter: Meter,
    pub world: Option<World>,
    /// the players' avatars (v13)
    avatars: Avatars,
    /// when the last AVATARS batch went out
    avatars_flushed: Instant,
    places_sent: Instant,
    /// the live map's answers: the track network, and the last traffic with its time
    web_map: Option<Message>,
    web_live: Option<(Instant, Message)>,
    running: bool,
    /// PONG serverTime counts from here: the world's `server_start`
    start: Instant,
}

fn now_ms(start: Instant) -> i64 {
    (start.elapsed().as_millis() as u64 & 0xFFFF_FFFF) as i64
}

impl Server {
    fn describe(&self, addr: PeerAddr) -> String {
        match addr {
            PeerAddr::Udp(a) => a.to_string(),
            PeerAddr::Ws(id) => match self.ws.get(&id) {
                Some(p) => format!("{} (WebSocket {id})", p.from),
                None => format!("WebSocket {id}"),
            },
        }
    }

    fn ip_of(&self, addr: PeerAddr) -> Option<IpAddr> {
        match addr {
            PeerAddr::Udp(a) => Some(a.ip()),
            PeerAddr::Ws(id) => self.ws.get(&id).map(|p| p.from.ip()),
        }
    }

    // -- tick ------------------------------------------------------------------------------

    fn tick(&mut self) {
        let now = Instant::now();
        if let Some(w) = self.world.as_mut() {
            let place = |id: u16| self.avatars.place(id).map(|p| [p.at[0], p.at[1]]);
            let players: Vec<Viewer> = self.peers.values().map(|p| Viewer { id: p.id, at: place(p.id) }).collect();
            if let Some(out) = w.update_for(now, &players) {
                self.world_log();
                self.send_world(out);
            }
        }
        for (player, train, what) in self.world.as_mut().map(World::take_offences).unwrap_or_default() {
            self.on_offence(player, train, what);
        }
        let lost: Vec<u64> = self.ws.iter().filter(|(_, p)| p.queued.load(Ordering::Relaxed) > WS_LOST).map(|(id, _)| *id).collect();
        for id in lost {
            log(format!("Closed {}: it doesn't take what it is sent", self.describe(PeerAddr::Ws(id))));
            self.remove_peer(PeerAddr::Ws(id), "removed", false);
            self.ws.remove(&id);
        }
        if now.duration_since(self.avatars_flushed).as_secs_f64() >= avatars::FLUSH_INTERVAL {
            self.avatars_flushed = now;
            self.flush_avatars();
        }
        if now.duration_since(self.places_sent).as_secs_f64() >= avatars::PLACES_INTERVAL {
            self.places_sent = now;
            self.send_places();
        }
        let timed_out: Vec<PeerAddr> = self
            .peers
            .values()
            .filter(|p| now.duration_since(p.last_recv).as_secs_f64() > if p.loading { LOADING_TIMEOUT } else { TIMEOUT })
            .map(|p| p.addr)
            .collect();
        for addr in timed_out {
            self.remove_peer(addr, "timed out", false);
        }
        self.check_afk(now);
        let deaf: Vec<PeerAddr> =
            self.peers.values().filter(|p| self.channels.get(&p.addr).is_some_and(|ch| ch.is_unconfirmed(p.heard))).map(|p| p.addr).collect();
        for addr in deaf {
            self.kick(addr, "Your game doesn't confirm what the server sends. You can join again", false);
        }
        let mut resend: Vec<(PeerAddr, Vec<u8>)> = Vec::new();
        for (addr, ch) in self.channels.iter_mut() {
            let peer = self.peers.get(addr);
            let rtt = peer.map_or(0, |p| p.rtt);
            let oldest = ch.pending.keys().copied().max_by_key(|seq| ch.next_send.wrapping_sub(*seq));
            for (seq, m) in ch.pending.iter_mut() {
                let silent = peer.is_some_and(|p| is_silent(p.loading, m.tries, p.last_recv, m.sent));
                if silent && Some(*seq) != oldest {
                    continue; // due as soon as it is heard again
                }
                if now.saturating_duration_since(m.sent).as_secs_f64() >= resend_after(rtt, m.tries) {
                    m.sent = now;
                    m.tries += 1;
                    if let Ok(d) = encode(m.t, &m.data, Some(*seq)) {
                        resend.push((*addr, d));
                    }
                }
            }
        }
        for (addr, d) in resend {
            self.stats.resent += 1;
            self.meter.resent();
            self.send_raw(addr, &d);
        }
    }

    /// Where all the players are, for their track plans (PLAYER_PLACES).
    fn send_places(&mut self) {
        let by_id: HashMap<u16, PeerAddr> = self.peers.values().map(|p| (p.id, p.addr)).collect();
        let mut ids: Vec<u16> = by_id.keys().copied().collect();
        ids.sort();
        for (to, data) in self.avatars.places(&ids) {
            if let Some(addr) = by_id.get(&to).copied() {
                self.send(addr, msg::PLAYER_PLACES, &data);
            }
        }
    }

    /// The avatars that changed, to the players near them (AVATARS).
    fn flush_avatars(&mut self) {
        let by_id: HashMap<u16, PeerAddr> = self.peers.values().map(|p| (p.id, p.addr)).collect();
        let mut ids: Vec<u16> = by_id.keys().copied().collect();
        ids.sort();
        for (to, data) in self.avatars.flush(&ids) {
            if let Some(addr) = by_id.get(&to).copied() {
                self.send(addr, msg::AVATARS, &data);
            }
        }
    }

    fn stop(&mut self) {
        for addr in self.peer_addrs() {
            self.send(addr, msg::LEAVE, &Data::new());
        }
        self.peers.clear();
        self.channels.clear();
        log("Server stopped.");
    }
}

/// Open the sockets and run until `quit` or Ctrl+C (SIGTERM on Unix).
pub async fn serve(cfg: Config, world: Option<World>) -> Result<(), String> {
    let addr = format!("{}:{}", cfg.bind, cfg.port);
    let udp = UdpSocket::bind(&addr).await.map_err(|e| format!("Could not open UDP port {}: {e}", cfg.port))?;
    let _ = udp.set_broadcast(true);
    let udp = Arc::new(udp);
    let (tx, rx) = mpsc::unbounded_channel::<Event>();

    log(format!(
        "Server '{}' listening on UDP {addr} (protocol {PROTOCOL_VERSION}, mod {} or newer, max {} players{})",
        cfg.name,
        cfg.min_mod_version,
        cfg.max_players,
        if cfg.password.is_some() { ", password: players log in through the launcher or mp-relay --password" } else { "" }
    ));
    if cfg.ws_port != 0 {
        let ws_addr = format!("{}:{}", cfg.bind, cfg.ws_port);
        let listener = TcpListener::bind(&ws_addr)
            .await
            .map_err(|e| format!("Could not open WebSocket port {}: {e}", cfg.ws_port))?;
        log(format!("WebSocket (mp-relay, launcher) on ws://{ws_addr}"));
        if cfg.web_map {
            log(format!("Live map for browsers on http://{ws_addr}/"));
        }
        if !cfg.trusted_proxies.is_empty() {
            log(format!("Trusted proxies: {} (players count by the address in their X-Forwarded-For)", cfg.trusted_proxies));
        }
        tokio::spawn(accept_ws(listener, tx.clone(), cfg.web_map, cfg.trusted_proxies.clone()));
    }
    tokio::spawn(recv_udp(udp.clone(), tx.clone()));
    spawn_console(tx.clone());
    tokio::spawn(signals(tx.clone()));

    let start = world.as_ref().map_or_else(Instant::now, World::server_start);
    let strikes = Strikes::new(cfg.rules.strikes, cfg.rules.strike_pause);
    let driving = Strikes::new(cfg.rules.driving_offences, STRIKE_PAUSE);
    let mut server = Server {
        cfg,
        udp,
        ws: HashMap::new(),
        ws_auth: HashMap::new(),
        password_lock: PasswordLock::default(),
        bans: Bans::default(),
        strikes,
        driving,
        udp_refused: RefusedSenders::default(),
        udp_joins: bucket(LIMIT_UDP_JOINS),
        own_addresses: (HashSet::new(), None),
        peers: HashMap::new(),
        channels: HashMap::new(),
        next_player_id: 1,
        stats: Stats::default(),
        meter: Meter::new(),
        world,
        avatars: Avatars::default(),
        avatars_flushed: Instant::now(),
        places_sent: Instant::now(),
        web_map: None,
        web_live: None,
        running: true,
        start,
    };
    server.world_log();
    log(HELP);
    run(&mut server, rx).await;
    server.stop();
    Ok(())
}

async fn run(server: &mut Server, mut rx: UnboundedReceiver<Event>) {
    let mut interval = tokio::time::interval(STEP);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    while server.running {
        tokio::select! {
            ev = rx.recv() => {
                let Some(ev) = ev else { break };
                let start = Instant::now();
                handle(server, ev);
                // everything that is there, then tick
                while let Ok(ev) = rx.try_recv() {
                    handle(server, ev);
                }
                server.meter.worked(start.elapsed());
            }
            _ = interval.tick() => {
                let start = Instant::now();
                server.tick();
                server.meter.ticked(start.elapsed());
            }
        }
    }
}

fn handle(server: &mut Server, ev: Event) {
    match ev {
        Event::Datagram(addr, d) => server.on_datagram(addr, &d),
        Event::WsOpen(id, peer) => {
            server.ws.insert(id, peer);
        }
        Event::WsClosed(id) => {
            let addr = PeerAddr::Ws(id);
            if server.peers.contains_key(&addr) {
                server.remove_peer(addr, "disconnected", false);
            }
            server.channels.remove(&addr);
            server.ws.remove(&id);
            server.ws_auth.remove(&id);
        }
        Event::WsText(id, text) => server.on_query(id, &text),
        Event::Console(line) => server.console(&line),
        Event::Quit => server.running = false,
    }
}

async fn signals(tx: UnboundedSender<Event>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                let _ = tx.send(Event::Quit);
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    let _ = tx.send(Event::Quit);
}

impl fmt::Display for PeerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PeerAddr::Udp(a) => write!(f, "{a}"),
            PeerAddr::Ws(id) => write!(f, "WebSocket {id}"),
        }
    }
}
