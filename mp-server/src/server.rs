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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{Sink, SinkExt, StreamExt};
use mp_proto::version;
use mp_proto::{decode, encode, msg, seq_diff, unframe, Data, Val, PROTOCOL_VERSION};
use serde_json::{json, Value};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

use crate::avatars::{self, Avatars};
use crate::mapcheck::{MapCheck, Verdict};
use crate::moderation::{self, address_key, describe_duration, is_local, parse_duration, split_word, Bans, Bucket, Connections, Rules, Strikes};
use crate::web;
use crate::world::traffic::{Offence, State};
use crate::world::{fmt_g, weather_name, weather_names, weather_preset, Out, World};

/// until an unacknowledged message is sent again: before the ping is known, and the limits
pub const RESEND_INTERVAL: f64 = 0.25;
pub const RESEND_MIN: f64 = 0.1;
pub const RESEND_MAX: f64 = 1.0;
/// WebSocket messages waiting for a slow connection: with more, positions are left out until
/// it has caught up (they would arrive late, the next ones are better)
pub const WS_BACKLOG: usize = 64;
pub const RELIABLE_WINDOW: i32 = 1024;
pub const TIMEOUT: f64 = 10.0;
pub use mp_proto::LOADING_TIMEOUT; // a client loading the map sends nothing for a while
pub const MAX_NAME_LENGTH: usize = 32;
pub const MAX_CHAT_LENGTH: usize = 200;
/// wrong passwords from one address before it has to wait AUTH_LOCK
pub const AUTH_MAX_FAILURES: u32 = 5;
pub const AUTH_LOCK: Duration = Duration::from_secs(60);
/// browsers asking for the live map within this time get the same answer
const LIVE_CACHE: Duration = Duration::from_millis(400);
const STEP: Duration = Duration::from_millis(50);
/// open WebSocket connections per address (launchers, relays, browsers)
const MAX_CONNECTIONS: usize = 16;
/// the largest WebSocket message taken; the largest datagram has 16 KB
const MAX_MESSAGE: usize = 64 * 1024;
/// waiting messages with which a connection is given up
const WS_LOST: usize = 20_000;
/// Limits as (per second, at once). A driving player sends about 40 datagrams a second, and
/// acknowledges some hundred messages at once after joining: a connection beyond this is closed.
const LIMIT_DATAGRAMS: (f64, f64) = (500.0, 5000.0);
const LIMIT_QUERIES: (f64, f64) = (10.0, 30.0);
/// The rest is only ignored where it is too much.
const LIMIT_JOINS: (f64, f64) = (0.2, 10.0);
const LIMIT_CHAT: (f64, f64) = (0.5, 12.0);
const LIMIT_TAKEOVERS: (f64, f64) = (0.5, 6.0);
/// changes of the character, and of loading or playing: everybody else or the log gets them
const LIMIT_CHANGES: (f64, f64) = (0.5, 10.0);
/// s before a player who does nothing is removed, they are asked whether they are there
const AFK_WARNING: f64 = 120.0;
const HELP: &str = "Commands: say <text> | players | status | trains | time | timescale <x> | weather <preset> | \
                    kick <player> [reason] | ban <player or address> [30m, 2h, 7d] [reason] | unban <address> | bans | quit";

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
    addr: SocketAddr,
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
}

/// Seconds until a reliable message is sent again after `tries` resends, for a ping in ms
/// (0: unknown): soon after the ACK should have come, then ever more rarely.
fn resend_after(rtt: i64, tries: u32) -> f64 {
    let first = if rtt <= 0 { RESEND_INTERVAL } else { (rtt as f64 * 0.002 + 0.05).clamp(RESEND_MIN, RESEND_MAX) };
    (first * f64::from(1u32 << tries.min(8))).min(RESEND_MAX)
}

/// Positions that the next message of the kind replaces anyway.
fn is_position(t: u8) -> bool {
    matches!(t, msg::TRAIN_STATES | msg::TRAIN_MOTION | msg::AVATARS)
}

#[derive(Default)]
struct Channel {
    next_send: u16,
    next_recv: u16,
    pending: BTreeMap<u16, Pending>,
    held: HashMap<u16, (u8, Data)>,
}

struct Peer {
    addr: PeerAddr,
    id: u16,
    name: String,
    nonce: i64,
    last_recv: Instant,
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
    /// players with an older mod are turned down
    pub min_mod_version: String,
    /// for a mod's map: what the players' map must be like
    pub map_check: Option<MapCheck>,
}

/// Login state of a WebSocket connection (servers with a password).
#[derive(Default)]
struct WsAuth {
    /// the challenge sent, until it is answered
    nonce: Option<String>,
    ok: bool,
}

pub struct Server {
    cfg: Config,
    udp: Arc<UdpSocket>,
    ws: HashMap<u64, WsPeer>,
    ws_auth: HashMap<u64, WsAuth>,
    /// wrong passwords by address: (count, last)
    auth_failures: HashMap<IpAddr, (u32, Instant)>,
    bans: Bans,
    strikes: Strikes,
    /// UDP senders turned away (password; logged once each)
    udp_refused: HashSet<SocketAddr>,
    /// this PC's addresses (password: the only UDP senders let in), and when last read
    own_addresses: (HashSet<IpAddr>, Option<Instant>),
    peers: HashMap<PeerAddr, Peer>,
    channels: HashMap<PeerAddr, Channel>,
    next_player_id: u16,
    stats: Stats,
    pub world: Option<World>,
    /// the players' avatars (v13)
    avatars: Avatars,
    /// when the last AVATARS batch went out
    avatars_flushed: Instant,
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
                Some(p) => format!("{} (WebSocket {id})", p.addr),
                None => format!("WebSocket {id}"),
            },
        }
    }

    fn ip_of(&self, addr: PeerAddr) -> Option<IpAddr> {
        match addr {
            PeerAddr::Udp(a) => Some(a.ip()),
            PeerAddr::Ws(id) => self.ws.get(&id).map(|p| p.addr.ip()),
        }
    }

    // -- sending ---------------------------------------------------------------------------

    fn send_raw(&mut self, addr: PeerAddr, datagram: &[u8]) {
        let result = match addr {
            PeerAddr::Udp(a) => self.udp.try_send_to(datagram, a).map(|_| ()).map_err(|e| e.to_string()),
            PeerAddr::Ws(id) => match self.ws.get(&id) {
                Some(p) => p.send(Message::Binary(datagram.to_vec().into())),
                None => Err("connection closed".into()),
            },
        };
        match result {
            Ok(()) => self.stats.sent += 1,
            Err(e) => {
                self.stats.errors += 1;
                if self.stats.errors <= 20 {
                    log(format!("Sending to {} failed: {e}", self.describe(addr)));
                }
            }
        }
    }

    /// Is this connection behind with what it was sent?
    fn is_behind(&self, addr: PeerAddr) -> bool {
        match addr {
            PeerAddr::Udp(_) => false,
            PeerAddr::Ws(id) => self.ws.get(&id).is_some_and(|p| p.queued.load(Ordering::Relaxed) > WS_BACKLOG),
        }
    }

    fn send(&mut self, addr: PeerAddr, t: u8, data: &Data) {
        if is_position(t) && self.is_behind(addr) {
            self.stats.skipped += 1;
            return;
        }
        match encode(t, data, None) {
            Ok(d) => self.send_raw(addr, &d),
            Err(e) => log(format!("Cannot encode {}: {e}", mp_proto::name(t))),
        }
    }

    fn send_reliable(&mut self, addr: PeerAddr, t: u8, data: Data) {
        let channel = self.channels.entry(addr).or_default();
        let seq = channel.next_send;
        channel.next_send = seq.wrapping_add(1);
        let encoded = encode(t, &data, Some(seq));
        channel.pending.insert(seq, Pending { t, data, sent: Instant::now(), tries: 0 });
        match encoded {
            Ok(d) => self.send_raw(addr, &d),
            Err(e) => log(format!("Cannot encode {}: {e}", mp_proto::name(t))),
        }
    }

    fn peer_addrs(&self) -> Vec<PeerAddr> {
        let mut v: Vec<PeerAddr> = self.peers.keys().copied().collect();
        v.sort();
        v
    }

    /// Unreliable message to every joined player.
    fn broadcast(&mut self, t: u8, data: &Data) {
        let Ok(d) = encode(t, data, None) else { return };
        for addr in self.peer_addrs() {
            if is_position(t) && self.is_behind(addr) {
                self.stats.skipped += 1;
            } else {
                self.send_raw(addr, &d);
            }
        }
    }

    fn broadcast_reliable(&mut self, t: u8, data: &Data) {
        for addr in self.peer_addrs() {
            self.send_reliable(addr, t, data.clone());
        }
    }

    fn send_world(&mut self, out: Vec<Out>) {
        for o in out {
            if let Some(ids) = &o.to {
                // only to these players
                let addrs: Vec<PeerAddr> =
                    self.peer_addrs().into_iter().filter(|a| self.peers.get(a).is_some_and(|p| ids.contains(&p.id))).collect();
                for addr in addrs {
                    if o.reliable {
                        self.send_reliable(addr, o.t, o.data.clone());
                    } else {
                        self.send(addr, o.t, &o.data);
                    }
                }
            } else if o.reliable {
                self.broadcast_reliable(o.t, &o.data);
            } else {
                self.broadcast(o.t, &o.data);
            }
        }
    }

    fn world_log(&mut self) {
        if let Some(w) = self.world.as_mut() {
            for line in w.take_log() {
                log(line);
            }
        }
    }

    // -- receiving -------------------------------------------------------------------------

    /// With a password: may this sender's datagrams through? (Closes a WebSocket
    /// connection that did not log in.)
    fn admitted(&mut self, addr: PeerAddr) -> bool {
        if self.cfg.password.is_none() {
            return true;
        }
        match addr {
            PeerAddr::Udp(a) => {
                if a.ip().is_loopback() || self.own_address(a.ip()) {
                    return true;
                }
                if self.udp_refused.insert(a) {
                    log(format!("Ignoring UDP from {a}: the server has a password, players connect with the launcher"));
                }
                false
            }
            PeerAddr::Ws(id) => {
                if self.ws_auth.get(&id).is_some_and(|a| a.ok) {
                    return true;
                }
                if let Some(p) = self.ws.remove(&id) {
                    let error = json!({"type": "error", "error": "this server needs a password"});
                    let _ = p.send(Message::Text(error.to_string().into()));
                    log(format!("Closed WebSocket {id} from {}: game traffic without logging in", p.addr));
                }
                false
            }
        }
    }

    /// Is `ip` one of this PC's addresses? (Read again at most every 5 s: VPN, DHCP.)
    fn own_address(&mut self, ip: IpAddr) -> bool {
        let (set, read) = &mut self.own_addresses;
        if set.contains(&ip) {
            return true;
        }
        if read.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            *set = if_addrs::get_if_addrs().map(|v| v.into_iter().map(|i| i.ip()).collect()).unwrap_or_default();
            *read = Some(Instant::now());
        }
        set.contains(&ip)
    }

    fn on_datagram(&mut self, addr: PeerAddr, datagram: &[u8]) {
        if matches!(addr, PeerAddr::Ws(id) if !self.ws.contains_key(&id)) {
            return; // the server has closed it, this was still on the way
        }
        if !self.admitted(addr) {
            return;
        }
        let decoded = unframe(datagram).and_then(decode);
        let (t, seq, data) = match decoded {
            Ok(v) => v,
            Err(e) => {
                self.stats.errors += 1;
                if self.stats.errors <= 20 {
                    log(format!("Bad packet from {}: {e}", self.describe(addr)));
                }
                return;
            }
        };
        self.stats.received += 1;
        if let Some(peer) = self.peers.get_mut(&addr) {
            peer.last_recv = Instant::now();
        }
        if let Some(seq) = seq {
            self.on_reliable(addr, seq, t, data);
        } else if t == msg::ACK {
            if let Some(ch) = self.channels.get_mut(&addr) {
                ch.pending.remove(&(data.int("seq") as u16));
            }
        } else {
            self.on_message(addr, t, data);
        }
    }

    fn on_reliable(&mut self, addr: PeerAddr, seq: u16, t: u8, data: Data) {
        self.send(addr, msg::ACK, &Data::new().with("seq", seq)); // also for duplicates: the first ack may be lost
        if !self.peers.contains_key(&addr) {
            return; // not joined: no reliable traffic
        }
        let channel = self.channels.entry(addr).or_default();
        let diff = seq_diff(seq, channel.next_recv);
        if !(0..=RELIABLE_WINDOW).contains(&diff) {
            return;
        }
        channel.held.insert(seq, (t, data));
        loop {
            let Some(channel) = self.channels.get_mut(&addr) else { return };
            let Some((t, data)) = channel.held.remove(&channel.next_recv) else { return };
            channel.next_recv = channel.next_recv.wrapping_add(1);
            self.on_reliable_message(addr, t, data);
        }
    }

    fn on_message(&mut self, addr: PeerAddr, t: u8, data: Data) {
        match t {
            msg::DISCOVER => {
                let info = Data::new()
                    .with("nonce", data.int("nonce"))
                    .with("version", PROTOCOL_VERSION)
                    .with("serverName", &self.cfg.name)
                    .with("mapName", &self.cfg.map_name)
                    .with("players", self.peers.len())
                    .with("maxPlayers", self.cfg.max_players);
                self.send(addr, msg::SERVER_INFO, &info);
            }
            msg::JOIN_REQUEST => self.on_join_request(addr, data),
            msg::PING => {
                if let Some(peer) = self.peers.get_mut(&addr) {
                    peer.rtt = data.int("rtt");
                    let pong = Data::new()
                        .with("seq", data.int("seq"))
                        .with("clientTime", data.int("clientTime"))
                        .with("serverTime", now_ms(self.start));
                    self.send(addr, msg::PONG, &pong);
                }
            }
            msg::LEAVE => {
                if self.peers.contains_key(&addr) {
                    self.remove_peer(addr, "left", false);
                }
            }
            msg::PLAYER_TRAIN => {
                if let (Some(peer), Some(world)) = (self.peers.get(&addr), self.world.as_mut()) {
                    let out = world.player_report(peer.id, &data, Instant::now());
                    self.send_world(out);
                }
            }
            msg::PLAYER_AVATAR => {
                if let Some(peer) = self.peers.get(&addr) {
                    self.avatars.report(peer.id, &data);
                }
            }
            msg::PLAYER_DOORS => self.on_player_doors(addr, &data),
            _ => {}
        }
    }

    /// Changes come reliably, repeats don't.
    fn on_player_doors(&mut self, addr: PeerAddr, data: &Data) {
        if let (Some(peer), Some(world)) = (self.peers.get(&addr), self.world.as_mut()) {
            let out = world.player_doors(peer.id, data);
            self.send_world(out);
        }
    }

    fn send_accept(&mut self, addr: PeerAddr) {
        let Some(peer) = self.peers.get(&addr) else { return };
        // the world's own date and time (shown when joining); without a world the server's
        let world_time = match &self.world {
            Some(w) => w.clock().unix_day() * 86400 + (w.clock().minute_of_day() * 60.0) as i64,
            None => chrono::Local::now().naive_local().and_utc().timestamp(),
        };
        let d = Data::new()
            .with("nonce", peer.nonce)
            .with("playerId", peer.id)
            .with("serverName", &self.cfg.name)
            .with("mapName", &self.cfg.map_name)
            .with("worldTime", world_time & 0xFFFF_FFFF);
        self.send(addr, msg::JOIN_ACCEPT, &d);
    }

    fn on_join_request(&mut self, addr: PeerAddr, data: Data) {
        let nonce = data.int("nonce");
        if self.peers.get(&addr).is_some_and(|p| p.nonce == nonce) {
            self.send_accept(addr); // repeated request: the accept got lost
            return;
        }
        if let PeerAddr::Ws(id) = addr {
            if self.ws.get_mut(&id).is_some_and(|p| !p.joins.take()) {
                return;
            }
        }
        let reject = |s: &mut Self, reason: String| {
            s.send(addr, msg::JOIN_REJECT, &Data::new().with("nonce", nonce).with("reason", &reason));
            log(format!("Rejected join from {}: {reason}", s.describe(addr)));
        };
        let ip = self.ip_of(addr);
        if let Some(reason) = ip.and_then(|ip| self.bans.check(ip)) {
            reject(self, reason);
            return;
        }
        let protocol = data.int("version");
        if protocol != PROTOCOL_VERSION as i64 {
            reject(self, format!("Protocol version {protocol}, server has {PROTOCOL_VERSION}"));
            return;
        }
        let mod_version = sanitize(data.str("modVersion"), MAX_NAME_LENGTH);
        if !version::is_new_enough(&mod_version, &self.cfg.min_mod_version) {
            reject(
                self,
                format!(
                    "Your multiplayer mod ({}) is too old, this server needs {} or newer",
                    if mod_version.is_empty() { "unknown version" } else { &mod_version },
                    self.cfg.min_mod_version
                ),
            );
            return;
        }
        match self.cfg.map_check.as_ref().map(|c| c.check_join(&sanitize(data.str("mapCheck"), 64))) {
            Some(Verdict::Reject(reason)) => {
                reject(self, reason);
                return;
            }
            Some(Verdict::Warn(text)) => log(format!("Join from {}: {text}", self.describe(addr))),
            _ => {}
        }
        if self.peers.contains_key(&addr) {
            self.remove_peer(addr, "reconnecting", true);
        }
        if self.peers.len() >= self.cfg.max_players {
            reject(self, "Server is full".into());
            return;
        }
        let per_address = self.cfg.rules.max_players_per_address;
        if let Some(ip) = ip.filter(|&ip| per_address > 0 && !is_local(ip)) {
            let same = self.peers.keys().filter(|&&a| self.ip_of(a).is_some_and(|other| address_key(other) == address_key(ip))).count();
            if same >= per_address {
                reject(self, format!("Too many players from your address, this server allows {per_address}"));
                return;
            }
        }
        let map = data.str("mapName");
        if !self.cfg.map_name.is_empty() && map != self.cfg.map_name {
            log(format!(
                "Join from {} with map '{map}', server map is '{}' (allowed until M1)",
                self.describe(addr),
                self.cfg.map_name
            ));
        }
        let id = self.next_player_id;
        self.next_player_id = self.next_player_id.wrapping_add(1).max(1);
        let peer = Peer {
            addr,
            id,
            name: sanitize(data.str("playerName"), MAX_NAME_LENGTH),
            nonce,
            last_recv: Instant::now(),
            rtt: 0,
            loading: false,
            active: Instant::now(),
            afk_warned: false,
            chats: bucket(LIMIT_CHAT),
            chat_warned: false,
            takeovers: bucket(LIMIT_TAKEOVERS),
            changes: bucket(LIMIT_CHANGES),
        };
        let name = peer.name.clone();
        self.peers.insert(addr, peer);
        self.channels.insert(addr, Channel::default());
        self.send_accept(addr);
        log(format!("{name} joined from {} (player {id}, mod {mod_version}).", self.describe(addr)));
        self.send_player_list();
        for look in self.avatars.looks_for(id) {
            self.send_reliable(addr, msg::PLAYER_LOOK, look);
        }
        if let Some(world) = self.world.as_ref() {
            for o in world.welcome() {
                if o.reliable {
                    self.send_reliable(addr, o.t, o.data);
                } else {
                    self.send(addr, o.t, &o.data);
                }
            }
        }
    }

    fn on_reliable_message(&mut self, addr: PeerAddr, t: u8, data: Data) {
        let Some(peer) = self.peers.get_mut(&addr) else { return };
        let (pid, pname) = (peer.id, peer.name.clone());
        if matches!(t, msg::PLAYER_STATE | msg::CHAT | msg::TAKEOVER_REQUEST) {
            (peer.active, peer.afk_warned) = (Instant::now(), false);
        }
        match t {
            msg::CHAT => {
                if !peer.chats.take() {
                    if !std::mem::replace(&mut peer.chat_warned, true) {
                        log(format!("{pname} writes too much, chat ignored"));
                        self.tell(addr, "You are writing too fast, the others don't get this");
                    }
                    return;
                }
                peer.chat_warned = false;
                let text = sanitize(data.str("text"), MAX_CHAT_LENGTH);
                log(format!("[chat] {pname}: {text}"));
                for other in self.peer_addrs() {
                    if other != addr {
                        self.send_reliable(other, msg::CHAT, Data::new().with("fromId", pid).with("text", &text));
                    }
                }
            }
            msg::PLAYER_STATE if data.int("state") == 2 => {} // at the controls: counted above
            msg::PLAYER_STATE => {
                peer.loading = data.int("state") == 1;
                if peer.changes.take() {
                    log(format!("{pname} is {}", if peer.loading { "loading the map" } else { "playing" }));
                }
            }
            msg::TAKEOVER_REQUEST => {
                let train_id = data.int("trainId") as u16;
                let hurried = !peer.takeovers.take();
                let key = self.strike_key(addr, pid);
                let (ok, reason, out) = match (self.strikes.paused(&key), self.world.as_mut()) {
                    _ if hurried => (false, "too many requests, wait a moment".to_string(), vec![]),
                    (Some(wait), _) => {
                        (false, format!("your trains held up the others too often, wait {}", describe_duration(wait)), vec![])
                    }
                    (_, None) => (false, "the server runs no trains".to_string(), vec![]),
                    (_, Some(w)) => w.request_takeover(pid, train_id),
                };
                self.world_log();
                self.send_reliable(
                    addr,
                    msg::TAKEOVER_REPLY,
                    Data::new().with("trainId", train_id).with("ok", ok as i64).with("reason", &reason),
                );
                self.send_world(out);
                if ok {
                    log(format!("{pname} takes over train {train_id}"));
                } else if !hurried {
                    log(format!("{pname} may not take over train {train_id}: {reason}"));
                }
            }
            msg::PLAYER_DOORS => self.on_player_doors(addr, &data),
            msg::PLAYER_VEHICLE => {
                if let Some(w) = self.world.as_mut() {
                    let out = w.player_vehicle(pid, &data);
                    self.send_world(out);
                }
            }
            msg::INTEREST => {
                if let Some(w) = self.world.as_mut() {
                    let out = w.player_interest(pid, &data);
                    self.send_world(out);
                }
            }
            msg::MAP_CHECK => {
                let nonce = peer.nonce;
                let Some(check) = &self.cfg.map_check else { return };
                let segments = sanitize(data.str("segments"), 64);
                match check.check_track(&segments, data.num("length"), &sanitize(data.str("signals"), 64)) {
                    Verdict::Ok => {}
                    Verdict::Warn(text) => log(format!("{pname}: {text}")),
                    Verdict::Reject(reason) => {
                        log(format!("{pname} has another track: {segments}, {:.1} m", data.num("length")));
                        // the player's channel goes with the player: not reliable, so three times
                        for _ in 0..3 {
                            self.send(addr, msg::JOIN_REJECT, &Data::new().with("nonce", nonce).with("reason", &reason));
                        }
                        self.remove_peer(addr, "removed: the map mod is not the server's", false);
                    }
                }
            }
            msg::PLAYER_LOOK => {
                if !peer.changes.take() {
                    return;
                }
                if let Some(look) = self.avatars.look(pid, &data) {
                    log(format!("{pname} appears as {}", look.str("character")));
                    for other in self.peer_addrs() {
                        if other != addr {
                            self.send_reliable(other, msg::PLAYER_LOOK, look.clone());
                        }
                    }
                }
            }
            msg::HANDBACK => {
                let train_id = data.int("trainId") as u16;
                if let Some(w) = self.world.as_mut() {
                    let (ok, out) = w.hand_back(Some(pid), train_id);
                    self.world_log();
                    self.send_world(out);
                    if ok {
                        log(format!("{pname} handed train {train_id} back"));
                    }
                }
            }
            _ => {}
        }
    }

    // -- peers -----------------------------------------------------------------------------

    fn remove_peer(&mut self, addr: PeerAddr, reason: &str, silent: bool) {
        let peer = self.peers.remove(&addr);
        self.channels.remove(&addr);
        let Some(peer) = peer else { return };
        self.avatars.player_left(peer.id); // the clients remove it with the player list
        if let Some(w) = self.world.as_mut() {
            let out = w.player_left(peer.id); // its train goes back to the AI
            self.world_log();
            self.send_world(out);
        }
        if !silent {
            log(format!("{} {reason}.", peer.name));
            self.send_player_list();
        }
    }

    fn player_list(&self) -> Vec<Data> {
        let mut peers: Vec<&Peer> = self.peers.values().collect();
        peers.sort_by_key(|p| p.id);
        peers.iter().map(|p| Data::new().with("id", p.id).with("name", &p.name).with("rtt", p.rtt)).collect()
    }

    fn send_player_list(&mut self) {
        let d = Data::new().with("players", Val::List(self.player_list()));
        self.broadcast_reliable(msg::PLAYER_LIST, &d);
    }

    /// Chat message from the server (id 0).
    fn say(&mut self, text: &str) {
        let text = sanitize(text, MAX_CHAT_LENGTH);
        self.broadcast_reliable(msg::CHAT, &Data::new().with("fromId", 0).with("text", &text));
    }

    /// Chat message from the server to one player.
    fn tell(&mut self, addr: PeerAddr, text: &str) {
        self.send_reliable(addr, msg::CHAT, Data::new().with("fromId", 0).with("text", sanitize(text, MAX_CHAT_LENGTH)));
    }

    // -- moderation ------------------------------------------------------------------------

    /// Who a player's strikes count for: the address, so that joining again doesn't help.
    fn strike_key(&self, addr: PeerAddr, player: u16) -> String {
        match self.ip_of(addr).filter(|&ip| !is_local(ip)) {
            Some(ip) => address_key(ip).to_string(),
            None => format!("player {player}"),
        }
    }

    /// Players who hold up the others (see `traffic::Offence`): warned, or their train is
    /// taken back; who does it again and again has to wait for the next one.
    fn on_offence(&mut self, player: u16, train_id: u16, what: Offence) {
        let Some((addr, name)) = self.peers.values().find(|p| p.id == player).map(|p| (p.addr, p.name.clone())) else { return };
        let why = match what {
            Offence::Astray => {
                log(format!("{name} drives train {train_id} where it has no way"));
                let left = self.world.as_ref().map_or(0.0, |w| w.traffic.wrong_way_take_back);
                let left = describe_duration(Duration::from_secs_f64(left));
                self.tell(addr, &format!("Your train is not on its route. Drive back within {left}, or the server takes it back"));
                return;
            }
            Offence::Idle => "doesn't drive on",
            Offence::Stalled => "still doesn't get on",
            Offence::Lost => "is not on its route",
        };
        log(format!("{name}'s train {train_id} {why}"));
        // what follows a warning that counted already doesn't count again
        let key = self.strike_key(addr, player);
        let too_often = what != Offence::Stalled && self.strikes.add(&key);
        if what == Offence::Idle && !too_often {
            return; // the AI drives in the player's game
        }
        let Some(w) = self.world.as_mut() else { return };
        let (ok, out) = w.hand_back(Some(player), train_id);
        self.world_log();
        self.send_world(out);
        if ok {
            log(format!("Train {train_id} taken back from {name}{}", if too_often { ", who has to wait for the next one" } else { "" }));
            let pause = if too_often {
                format!(". You can take over a train again in {}", describe_duration(self.cfg.rules.strike_pause))
            } else {
                String::new()
            };
            self.tell(addr, &format!("The server has taken your train back: it {why}{pause}"));
        }
    }

    /// Removes a player and tells why; its connection is closed.
    fn kick(&mut self, addr: PeerAddr, reason: &str) {
        let Some(nonce) = self.peers.get(&addr).map(|p| p.nonce) else { return };
        // the player's channel goes with the player: not reliable, so three times
        for _ in 0..3 {
            self.send(addr, msg::JOIN_REJECT, &Data::new().with("nonce", nonce).with("reason", reason));
        }
        self.remove_peer(addr, &format!("removed: {reason}"), false);
        if let PeerAddr::Ws(id) = addr {
            self.ws.remove(&id); // closes once everything is written
        }
    }

    /// Players who do nothing for a long time take up a place: asked first, then removed.
    fn check_afk(&mut self, now: Instant) {
        let afk_kick = self.cfg.rules.afk_kick;
        if afk_kick <= 0.0 {
            return;
        }
        for addr in self.peer_addrs() {
            let Some(peer) = self.peers.get_mut(&addr) else { continue };
            // nobody can do anything while the map loads
            let limit = if peer.loading { afk_kick.max(LOADING_TIMEOUT) } else { afk_kick };
            let idle = now.saturating_duration_since(peer.active).as_secs_f64();
            let warning = AFK_WARNING.min(limit / 2.0);
            if idle >= limit {
                let time = describe_duration(Duration::from_secs_f64(limit));
                self.kick(addr, &format!("You did nothing for {time} and were removed to make room for others. You can join again"));
            } else if idle >= limit - warning && !peer.loading && !std::mem::replace(&mut peer.afk_warned, true) {
                log(format!("{} seems to be away", peer.name));
                let time = describe_duration(Duration::from_secs_f64(warning));
                self.tell(addr, &format!("Are you still there? If you do nothing, you will be removed in {time}"));
            }
        }
    }

    /// The player with this id or name (case ignored), or why there is none.
    fn find_player(&self, who: &str) -> Result<PeerAddr, String> {
        if let Some(p) = who.parse::<u16>().ok().and_then(|id| self.peers.values().find(|p| p.id == id)) {
            return Ok(p.addr);
        }
        let named: Vec<&Peer> = self.peers.values().filter(|p| p.name.to_lowercase() == who.to_lowercase()).collect();
        match named[..] {
            [p] => Ok(p.addr),
            [] => Err(format!("No player '{who}': the id or the name, in quotes if it has spaces (see players)")),
            _ => Err(format!("Several players are called '{who}': use the id (see players)")),
        }
    }

    fn console_kick(&mut self, arg: &str) {
        let (who, reason) = split_word(arg);
        match self.find_player(who) {
            Ok(addr) => {
                let reason = if reason.is_empty() { String::new() } else { format!(": {}", sanitize(reason, MAX_CHAT_LENGTH)) };
                self.kick(addr, &format!("You were removed from this server{reason}"));
            }
            Err(e) => log(e),
        }
    }

    fn console_ban(&mut self, arg: &str) {
        let (who, rest) = split_word(arg);
        let (first, after) = split_word(rest);
        let (duration, reason) = match parse_duration(first) {
            Some(d) => (d, after),
            None => (moderation::BAN_DEFAULT, rest),
        };
        let reason = sanitize(reason, MAX_CHAT_LENGTH);
        let (ip, name) = match who.parse::<IpAddr>() {
            Ok(ip) => (ip, "-".to_string()),
            Err(_) => {
                let addr = match self.find_player(who) {
                    Ok(addr) => addr,
                    Err(e) => return log(e),
                };
                let (Some(ip), Some(name)) = (self.ip_of(addr), self.peers.get(&addr).map(|p| p.name.clone())) else { return };
                if is_local(ip) {
                    return log(format!(
                        "{name} comes from {ip}, the address of this network or of a proxy: a ban would keep out everybody behind it. \
                         Use kick, or 'ban {ip}' if you mean all of them"
                    ));
                }
                (ip, name)
            }
        };
        self.bans.add(ip, duration, &name, &reason);
        log(format!("Banned {} ({name}) for {}, until the server restarts at most", address_key(ip), describe_duration(duration)));
        let text = self.bans.check(ip).unwrap_or_default();
        let banned: Vec<PeerAddr> =
            self.peer_addrs().into_iter().filter(|&a| self.ip_of(a).is_some_and(|other| address_key(other) == address_key(ip))).collect();
        for addr in banned {
            self.kick(addr, &text);
        }
    }

    // -- tick ------------------------------------------------------------------------------

    fn tick(&mut self) {
        let now = Instant::now();
        if let Some(w) = self.world.as_mut() {
            if let Some(out) = w.update(now) {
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
        let mut resend: Vec<(PeerAddr, Vec<u8>)> = Vec::new();
        for (addr, ch) in self.channels.iter_mut() {
            let rtt = self.peers.get(addr).map_or(0, |p| p.rtt);
            for (seq, m) in ch.pending.iter_mut() {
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
            self.send_raw(addr, &d);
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

    pub fn status(&self) -> String {
        let ws = if self.cfg.ws_port == 0 { "no WebSocket".to_string() } else { format!("WebSocket {}", self.cfg.ws_port) };
        let mut lines = vec![format!(
            "Server '{}' on UDP {}, {ws}, map '{}', {}/{} players, packets sent {}, received {}, resent {}, skipped {}, errors {}",
            self.cfg.name,
            self.cfg.port,
            if self.cfg.map_name.is_empty() { "-" } else { &self.cfg.map_name },
            self.peers.len(),
            self.cfg.max_players,
            self.stats.sent,
            self.stats.received,
            self.stats.resent,
            self.stats.skipped,
            self.stats.errors
        )];
        if let Some(w) = &self.world {
            lines.push(w.status());
        }
        lines.push(format!("Avatars: {} placed", self.avatars.count()));
        let mut peers: Vec<&Peer> = self.peers.values().collect();
        peers.sort_by_key(|p| p.id);
        for p in peers {
            let pending = self.channels.get(&p.addr).map(|c| c.pending.len()).unwrap_or(0);
            lines.push(format!(
                "  {:3} {:20} {}  rtt {} ms, {pending} unacked{}",
                p.id,
                p.name,
                self.describe(p.addr),
                p.rtt,
                if p.loading { ", loading" } else { "" }
            ));
        }
        lines.join("\n")
    }

    fn console(&mut self, line: &str) {
        let line = line.trim();
        let (cmd, arg) = match line.split_once(' ') {
            Some((c, a)) => (c, a.trim()),
            None => (line, ""),
        };
        match cmd {
            "say" if !arg.is_empty() => {
                self.say(arg);
                log(format!("[chat] Server: {arg}"));
            }
            "players" | "status" => log(self.status()),
            "trains" if self.world.is_some() => {
                let w = self.world.as_ref().unwrap();
                log(format!("{}\n{}", w.status(), w.train_list()));
            }
            "time" if self.world.is_some() => log(self.world.as_ref().unwrap().status()),
            "timescale" if self.world.is_some() && !arg.is_empty() => match arg.parse::<f64>() {
                Ok(v) if v.is_finite() => {
                    let c = self.world.as_mut().unwrap().clock_mut();
                    c.timescale = v.clamp(0.0, 60.0);
                    log(format!("Time scale x{}", fmt_g(c.timescale)));
                }
                _ => log("timescale <factor>, e.g. timescale 10"),
            },
            "weather" if self.world.is_some() => match weather_preset(arg).filter(|_| !arg.is_empty()) {
                None => log(format!(
                    "Weather {}; weather <preset>: {}",
                    weather_name(self.world.as_ref().unwrap().weather),
                    weather_names()
                )),
                Some(p) => {
                    let out = self.world.as_mut().unwrap().set_weather(p);
                    self.send_world(out);
                    log(format!("Weather now {}", weather_name(p)));
                }
            },
            "kick" if !arg.is_empty() => self.console_kick(arg),
            "ban" if !arg.is_empty() => self.console_ban(arg),
            "unban" if !arg.is_empty() => log(match arg.parse::<IpAddr>() {
                Ok(ip) if self.bans.remove(ip) => format!("{} may join again", address_key(ip)),
                Ok(ip) => format!("{ip} is not banned"),
                Err(_) => "unban <address> (see bans)".to_string(),
            }),
            "bans" => {
                let list = self.bans.list();
                log(if list.is_empty() { "Nobody is banned".to_string() } else { list.join("\n") });
            }
            "quit" | "exit" | "stop" => self.running = false,
            "" => {}
            _ => log(HELP),
        }
    }

    // -- launcher queries -------------------------------------------------------------------

    /// Server, world and players for a server browser.
    pub fn info(&self) -> Value {
        let mut players: Vec<&Peer> = self.peers.values().collect();
        players.sort_by_key(|p| p.id);
        let mut v = json!({
            "type": "info",
            "name": self.cfg.name,
            "map": self.cfg.map_name,
            "protocol": PROTOCOL_VERSION,
            "players": players.len(),
            "maxPlayers": self.cfg.max_players,
            "playerNames": players.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
            "password": self.cfg.password.is_some(),
            "mapMod": self.cfg.map_check.as_ref().map(|c| c.mod_name.as_str()),
        });
        if let Some(w) = &self.world {
            let t = &w.traffic;
            let visible = t.trains.values().filter(|tr| !tr.is_hidden());
            let (mut trains, mut free, mut driven) = (0, 0, 0);
            for tr in visible {
                trains += 1;
                if tr.driver.is_some() {
                    driven += 1;
                } else if tr.state == State::Dwell {
                    free += 1;
                }
            }
            let c = w.clock();
            let m = c.minute_of_day();
            v["worldTime"] = json!(format!(
                "{} {:02}:{:02}",
                crate::dates::iso(c.unix_day()),
                (m / 60.0).floor() as i64,
                (m % 60.0).floor() as i64
            ));
            v["timescale"] = json!(c.timescale);
            v["weather"] = json!(weather_name(w.weather));
            v["trains"] = json!(trains);
            v["freeTrains"] = json!(free);
            v["drivenTrains"] = json!(driven);
        }
        v
    }

    fn logged_in(&self, id: u64) -> bool {
        self.cfg.password.is_none() || self.ws_auth.get(&id).is_some_and(|a| a.ok)
    }

    fn on_auth(&mut self, id: u64, request: &Value) -> Value {
        let Some(password) = self.cfg.password.clone() else {
            return json!({"type": "auth", "ok": true}); // open server: nothing to check
        };
        let Some(ip) = self.ws.get(&id).map(|p| p.addr.ip()) else {
            return json!({"type": "auth", "ok": false, "error": "connection closed"});
        };
        if let Some((n, last)) = self.auth_failures.get(&ip) {
            if *n >= AUTH_MAX_FAILURES && last.elapsed() < AUTH_LOCK {
                return json!({"type": "auth", "ok": false, "error": "too many wrong passwords: wait a minute"});
            }
        }
        let auth = self.ws_auth.entry(id).or_default();
        let (Some(nonce), Some(proof)) = (auth.nonce.take(), request.get("proof").and_then(Value::as_str)) else {
            return json!({"type": "auth", "ok": false, "error": "ask for a challenge first"});
        };
        if mp_proto::auth::verify(&password, &nonce, proof) {
            auth.ok = true;
            self.auth_failures.remove(&ip);
            log(format!("WebSocket {id} from {ip} logged in"));
            json!({"type": "auth", "ok": true})
        } else {
            let entry = self.auth_failures.entry(ip).or_insert((0, Instant::now()));
            if entry.1.elapsed() >= AUTH_LOCK {
                entry.0 = 0;
            }
            entry.0 += 1;
            entry.1 = Instant::now();
            log(format!("WebSocket {id} from {ip}: wrong password ({} in a row)", entry.0));
            json!({"type": "auth", "ok": false, "error": "wrong password"})
        }
    }

    /// The live map's answers (web_map), or an error.
    fn web_answer(&mut self, id: u64, kind: &str) -> Message {
        let error = |text: &str| Message::Text(json!({"type": "error", "error": text}).to_string().into());
        if !self.cfg.web_map {
            return error("the live map is off");
        }
        if !self.logged_in(id) {
            return error("this server needs a password");
        }
        let Some(world) = &self.world else { return error("the server runs no trains") };
        if kind == "map" {
            let name = &self.cfg.name;
            return self
                .web_map
                .get_or_insert_with(|| Message::Text(web::map_json(world, name).to_string().into()))
                .clone();
        }
        if let Some((at, answer)) = &self.web_live {
            if at.elapsed() < LIVE_CACHE {
                return answer.clone();
            }
        }
        let mut players: Vec<(u16, String)> = self.peers.values().map(|p| (p.id, p.name.clone())).collect();
        players.sort();
        let answer = Message::Text(web::live_json(world, &players).to_string().into());
        self.web_live = Some((Instant::now(), answer.clone()));
        answer
    }

    fn on_query(&mut self, id: u64, text: &str) {
        let request: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        if let Some(kind @ ("map" | "live")) = request.get("type").and_then(Value::as_str) {
            let answer = self.web_answer(id, kind);
            if let Some(p) = self.ws.get(&id) {
                let _ = p.send(answer);
            }
            return;
        }
        let answer = match request.get("type").and_then(Value::as_str) {
            Some("info") => self.info(),
            Some("challenge") => {
                use rand::Rng as _;
                let nonce = mp_proto::auth::nonce_from(&rand::thread_rng().gen::<[u8; 32]>());
                self.ws_auth.entry(id).or_default().nonce = Some(nonce.clone());
                json!({"type": "challenge", "nonce": nonce})
            }
            Some("auth") => self.on_auth(id, &request),
            _ => json!({"type": "error", "error": "unknown request"}),
        };
        if let Some(p) = self.ws.get(&id) {
            let _ = p.send(Message::Text(answer.to_string().into()));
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
        tokio::spawn(accept_ws(listener, tx.clone(), cfg.web_map));
    }
    tokio::spawn(recv_udp(udp.clone(), tx.clone()));
    spawn_console(tx.clone());
    tokio::spawn(signals(tx.clone()));

    let start = world.as_ref().map_or_else(Instant::now, World::server_start);
    let strikes = Strikes::new(cfg.rules.strikes, cfg.rules.strike_pause);
    let mut server = Server {
        cfg,
        udp,
        ws: HashMap::new(),
        ws_auth: HashMap::new(),
        auth_failures: HashMap::new(),
        bans: Bans::default(),
        strikes,
        udp_refused: HashSet::new(),
        own_addresses: (HashSet::new(), None),
        peers: HashMap::new(),
        channels: HashMap::new(),
        next_player_id: 1,
        stats: Stats::default(),
        world,
        avatars: Avatars::default(),
        avatars_flushed: Instant::now(),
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
                handle(server, ev);
                // everything that is there, then tick
                while let Ok(ev) = rx.try_recv() {
                    handle(server, ev);
                }
            }
            _ = interval.tick() => server.tick(),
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

async fn recv_udp(udp: Arc<UdpSocket>, tx: UnboundedSender<Event>) {
    let mut buf = vec![0u8; 65536];
    loop {
        match udp.recv_from(&mut buf).await {
            Ok((n, addr)) => {
                if tx.send(Event::Datagram(PeerAddr::Udp(addr), buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            // Windows: ICMP "port unreachable" of a gone client shows up as a recv error
            Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
        }
    }
}

async fn accept_ws(listener: TcpListener, tx: UnboundedSender<Event>, web_map: bool) {
    let mut next_id: u64 = 1;
    let connections = Connections::default();
    let mut refusals = Bucket::new(0.1, 5.0); // lines about it in the log
    loop {
        let (stream, addr) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                log(format!("WebSocket accept failed: {e}"));
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(open) = connections.open(addr.ip(), MAX_CONNECTIONS) else {
            if refusals.take() {
                log(format!("Refused a connection from {}: it has {MAX_CONNECTIONS} open", addr.ip()));
            }
            continue;
        };
        let id = next_id;
        next_id += 1;
        let tx = tx.clone();
        tokio::spawn(async move {
            let _open = open; // counts until the connection is over
            let _ = stream.set_nodelay(true);
            match tokio::time::timeout(Duration::from_secs(10), web::is_websocket(&stream)).await {
                Ok(Some(true)) => {}
                Ok(Some(false)) => {
                    let _ = tokio::time::timeout(Duration::from_secs(30), web::serve(stream, web_map)).await;
                    return;
                }
                _ => return,
            }
            let limits = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
            let accept = tokio_tungstenite::accept_async_with_config(stream, Some(limits));
            let ws = match tokio::time::timeout(Duration::from_secs(10), accept).await {
                Ok(Ok(ws)) => ws,
                Ok(Err(e)) => {
                    log(format!("WebSocket handshake with {addr} failed: {e}"));
                    return;
                }
                Err(_) => return,
            };
            let (sink, mut stream) = ws.split();
            let (otx, orx) = mpsc::unbounded_channel::<Message>();
            let queued = Arc::new(AtomicUsize::new(0));
            if tx.send(Event::WsOpen(id, WsPeer { tx: otx, addr, queued: queued.clone(), joins: bucket(LIMIT_JOINS) })).is_err() {
                return;
            }
            // of its own, so that a slow connection does not keep what the player sends waiting
            let mut writer = tokio::spawn(write_ws(sink, orx, queued));
            // counted here, before the server has any work with it
            let (mut datagrams, mut queries) = (bucket(LIMIT_DATAGRAMS), bucket(LIMIT_QUERIES));
            loop {
                tokio::select! {
                    m = stream.next() => match m {
                        Some(Ok(Message::Binary(b))) => {
                            if !datagrams.take() {
                                log(format!("Closed WebSocket {id} from {addr}: too many messages"));
                                break;
                            }
                            if tx.send(Event::Datagram(PeerAddr::Ws(id), b.to_vec())).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Text(t))) => {
                            if !queries.take() {
                                log(format!("Closed WebSocket {id} from {addr}: too many queries"));
                                break;
                            }
                            if tx.send(Event::WsText(id, t.to_string())).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        Some(Ok(_)) => {} // ping/pong handled by tungstenite
                    },
                    _ = &mut writer => break, // connection lost, or closed by the server
                }
            }
            let _ = tx.send(Event::WsClosed(id)); // the server drops its sender: the writer ends
        });
    }
}

/// Writes a player's messages; those that wait together go out in one go.
async fn write_ws<S: Sink<Message> + Unpin>(mut sink: S, mut rx: UnboundedReceiver<Message>, queued: Arc<AtomicUsize>) {
    while let Some(m) = rx.recv().await {
        let mut next = Some(m);
        let mut n = 0;
        while let Some(m) = next {
            if sink.feed(m).await.is_err() {
                return;
            }
            n += 1;
            next = rx.try_recv().ok();
        }
        if sink.flush().await.is_err() {
            return;
        }
        queued.fetch_sub(n, Ordering::Relaxed);
    }
    let _ = sink.close().await;
}

/// Console commands from stdin (a thread; ends quietly when there is no stdin, as under
/// systemd or docker).
fn spawn_console(tx: UnboundedSender<Event>) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    if tx.send(Event::Console(line.clone())).is_err() {
                        return;
                    }
                }
            }
        }
    });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resends_follow_the_ping() {
        assert_eq!(resend_after(0, 0), RESEND_INTERVAL, "ping unknown");
        assert_eq!(resend_after(5, 0), RESEND_MIN);
        assert!((resend_after(100, 0) - 0.25).abs() < 1e-9);
        assert!((resend_after(300, 0) - 0.65).abs() < 1e-9, "not before the ACK can be there");
        assert!((resend_after(100, 1) - 0.5).abs() < 1e-9 && resend_after(100, 2) == RESEND_MAX, "ever more rarely");
        assert_eq!(resend_after(5, 200), RESEND_MAX);
        assert_eq!(resend_after(60_000, 0), RESEND_MAX);
    }

    #[tokio::test]
    async fn waiting_messages_are_counted() {
        let (tx, rx) = mpsc::unbounded_channel();
        let queued = Arc::new(AtomicUsize::new(0));
        let peer = WsPeer { tx, addr: "127.0.0.1:1".parse().unwrap(), queued: queued.clone(), joins: bucket(LIMIT_JOINS) };
        for i in 0..100 {
            peer.send(Message::Text(i.to_string().into())).unwrap();
        }
        assert_eq!(queued.load(Ordering::Relaxed), 100);
        drop(peer);
        write_ws(futures_util::sink::drain().sink_map_err(|_| ()), rx, queued.clone()).await;
        assert_eq!(queued.load(Ordering::Relaxed), 0, "all written");
    }
}
