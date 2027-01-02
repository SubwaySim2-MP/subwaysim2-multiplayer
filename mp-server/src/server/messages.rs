//! The players' messages: joining, leaving, chat, taking over trains; the player list.

use std::time::{Duration, Instant};

use mp_proto::auth::key_tag;
use mp_proto::{msg, version, Data, Val, PROTOCOL_VERSION};

use super::{bucket, log, now_ms, sanitize, Channel, Peer, PeerAddr, Server, LIMIT_CHANGES, LIMIT_CHAT, LIMIT_TAKEOVERS, LIMIT_USES, MAX_CHAT_LENGTH, MAX_NAME_LENGTH};
use crate::mapcheck::Verdict;
use crate::moderation::{address_key, describe_duration, is_local};

/// The next player id from `next` on that nobody has. (0 is the server.)
pub(super) fn free_id(next: u16, used: impl Fn(u16) -> bool) -> u16 {
    let mut id = next.max(1);
    for _ in 0..u16::MAX {
        if !used(id) {
            break;
        }
        id = id.wrapping_add(1).max(1);
    }
    id
}

impl Server {
    pub(super) fn on_message(&mut self, addr: PeerAddr, t: u8, data: Data) {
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
        let allowed = match addr {
            PeerAddr::Ws(id) => self.ws.get_mut(&id).is_none_or(|p| p.joins.take()),
            PeerAddr::Udp(_) => self.udp_joins.take(),
        };
        if !allowed {
            return; // the game asks again
        }
        // hopeless: asking again won't help
        let reject = |s: &mut Self, reason: String, hopeless: bool| {
            s.send(addr, msg::JOIN_REJECT, &Data::new().with("nonce", nonce).with("reason", &reason).with("final", hopeless as i64));
            log(format!("Rejected join from {}: {reason}", s.describe(addr)));
        };
        let ip = self.ip_of(addr);
        if let Some(reason) = self.bans.check(ip, None) {
            reject(self, reason, true);
            return;
        }
        let protocol = data.int("version");
        if protocol != PROTOCOL_VERSION as i64 {
            reject(self, format!("Protocol version {protocol}, server has {PROTOCOL_VERSION}"), true);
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
                true,
            );
            return;
        }
        if let Err(reason) = self.check_mods(addr) {
            reject(self, reason, true);
            return;
        }
        match self.cfg.map_check.as_ref().map(|c| c.check_join(&sanitize(data.str("mapCheck"), 64))) {
            Some(Verdict::Reject(reason)) => {
                reject(self, reason, true);
                return;
            }
            Some(Verdict::Warn(text)) => log(format!("Join from {}: {text}", self.describe(addr))),
            _ => {}
        }
        if self.peers.contains_key(&addr) {
            self.remove_peer(addr, "reconnecting", true);
        }
        if self.peers.len() >= self.cfg.max_players {
            reject(self, "Server is full".into(), false);
            return;
        }
        let per_address = self.cfg.rules.max_players_per_address;
        if let Some(ip) = ip.filter(|&ip| per_address > 0 && !is_local(ip)) {
            let same = self.peers.keys().filter(|&&a| self.ip_of(a).is_some_and(|other| address_key(other) == address_key(ip))).count();
            if same >= per_address {
                reject(self, format!("Too many players from your address, this server allows {per_address}"), false);
                return;
            }
        }
        let map = data.str("mapName");
        // from the main menu it is empty: the game loads the server's map
        if !map.is_empty() && !self.cfg.map_name.is_empty() && map != self.cfg.map_name {
            log(format!("Join from {} with map '{map}', server map is '{}'", self.describe(addr), self.cfg.map_name));
        }
        let id = free_id(self.next_player_id, |id| self.peers.values().any(|p| p.id == id));
        self.next_player_id = id.wrapping_add(1).max(1);
        let peer = Peer {
            addr,
            id,
            name: sanitize(data.str("playerName"), MAX_NAME_LENGTH),
            nonce,
            last_recv: Instant::now(),
            heard: Duration::ZERO,
            rtt: 0,
            loading: false,
            active: Instant::now(),
            afk_warned: false,
            chats: bucket(LIMIT_CHAT),
            chat_warned: false,
            takeovers: bucket(LIMIT_TAKEOVERS),
            changes: bucket(LIMIT_CHANGES),
            uses: bucket(LIMIT_USES),
            key: None,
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

    pub(super) fn on_reliable_message(&mut self, addr: PeerAddr, t: u8, data: Data) {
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
            msg::PLAYER_KEY => {
                let key = data.str("key");
                // once: who could change it could shed a pause
                if peer.key.is_none() && key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    let key = key.to_ascii_lowercase();
                    peer.key = Some(key.clone());
                    log(format!("{pname} is player #{}", key_tag(&key)));
                    // the key only comes after the join
                    if let Some(text) = self.bans.check(None, Some(&key)) {
                        self.kick(addr, &text, true);
                    }
                }
            }
            msg::PLAYER_STATE if data.int("state") == 2 => {} // at the controls: counted above
            msg::PLAYER_STATE => {
                // who drives has loaded the map: no long silence with a train in their hands
                peer.loading = data.int("state") == 1 && !self.world.as_ref().is_some_and(|w| w.is_driving(pid));
                if peer.changes.take() {
                    log(format!("{pname} is {}", if peer.loading { "loading the map" } else { "playing" }));
                }
            }
            msg::TAKEOVER_REQUEST => {
                let train_id = data.int("trainId") as u16;
                let (hurried, loading) = (!peer.takeovers.take(), peer.loading);
                let key = peer.key.clone();
                let (ok, reason, out) = match (key.as_deref().and_then(|k| self.strikes.paused(k)), self.world.as_mut()) {
                    _ if hurried => (false, "too many requests, wait a moment".to_string(), vec![]),
                    // a train would wait up to LOADING_TIMEOUT for a player who is gone
                    _ if loading => (false, "your map is still loading".to_string(), vec![]),
                    // pauses count for the key: without one there would be none
                    _ if key.is_none() => (false, "your multiplayer mod sent no player key".to_string(), vec![]),
                    (Some(wait), _) => {
                        let why = if wait.by_host { "you may not take over a train for now" } else { "your trains held up the others too often" };
                        (false, format!("{why}, wait {}", describe_duration(wait.left)), vec![])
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
            msg::PLAYER_USE => {
                if peer.loading || !peer.uses.take() {
                    return;
                }
                if let Some(w) = self.world.as_mut() {
                    let out = w.player_use(pid, &data, self.avatars.place(pid));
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
                            self.send(addr, msg::JOIN_REJECT, &Data::new().with("nonce", nonce).with("reason", &reason).with("final", 1));
                        }
                        self.remove_peer(addr, "removed: the map is not the server's", false);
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
            msg::PLAYER_COUPLING => {
                if !peer.changes.take() {
                    return;
                }
                if let Some(w) = self.world.as_mut() {
                    let out = w.player_coupling(pid, &data);
                    self.world_log();
                    self.send_world(out);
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

    pub(super) fn remove_peer(&mut self, addr: PeerAddr, reason: &str, silent: bool) {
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
    pub(super) fn say(&mut self, text: &str) {
        let text = sanitize(text, MAX_CHAT_LENGTH);
        self.broadcast_reliable(msg::CHAT, &Data::new().with("fromId", 0).with("text", &text));
    }

    /// Chat message from the server to one player.
    pub(super) fn tell(&mut self, addr: PeerAddr, text: &str) {
        self.send_reliable(addr, msg::CHAT, Data::new().with("fromId", 0).with("text", sanitize(text, MAX_CHAT_LENGTH)));
    }
}
