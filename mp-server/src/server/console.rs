//! The server's console: its commands, and what they show.

use std::net::IpAddr;

use mp_proto::auth::key_tag;
use tokio::sync::mpsc::UnboundedSender;

use super::meter::Meter;
use super::{log, sanitize, Event, Peer, PeerAddr, Server, MAX_CHAT_LENGTH};
use crate::moderation::{self, address_key, describe_duration, is_local, parse_duration, split_word};
use crate::world::{fmt_g, weather_name, weather_names, weather_preset};

pub(super) const HELP: &str = "Commands: say <text> | players | status | net | trains | time | timescale <x> | weather <preset> | remove <train> | \
                    takeback <train> [30m, 2h, 7d] [reason] | kick <player> [reason] | ban <player or address> [30m, 2h, 7d] [reason] | unban <address or name> | bans | quit";

impl Server {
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
                self.kick(addr, &format!("You were removed from this server{reason}"), false);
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
        let (ip, key, name) = match who.parse::<IpAddr>() {
            Ok(ip) => (Some(ip), None, "-".to_string()),
            Err(_) => {
                let addr = match self.find_player(who) {
                    Ok(addr) => addr,
                    Err(e) => return log(e),
                };
                let Some((name, key)) = self.peers.get(&addr).map(|p| (p.name.clone(), p.key.clone())) else { return };
                // a local address says nothing about who it is
                let ip = self.ip_of(addr).filter(|&ip| !is_local(ip));
                if ip.is_none() && key.is_none() {
                    return log(format!("{name} has sent no player key and no address of their own: use kick"));
                }
                (ip, key, name)
            }
        };
        self.bans.add(ip, key.as_deref(), duration, &name, &reason);
        let whom = ip.map_or_else(|| format!("{name} by the player key"), |ip| format!("{} ({name})", address_key(ip)));
        log(format!("Banned {whom} for {}, until the server restarts at most", describe_duration(duration)));
        for addr in self.peer_addrs() {
            let (ip, key) = (self.ip_of(addr), self.peers.get(&addr).and_then(|p| p.key.clone()));
            if let Some(text) = self.bans.check(ip, key.as_deref()) {
                self.kick(addr, &text, true);
            }
        }
    }

    fn console_takeback(&mut self, arg: &str) {
        let (train, rest) = split_word(arg);
        let Ok(train_id) = train.parse::<u16>() else { return log("takeback <train id> [30m, 2h, 7d] [reason] (see trains)") };
        let (first, after) = split_word(rest);
        let (pause, reason) = match parse_duration(first) {
            Some(d) => (Some(d), after),
            None => (None, rest),
        };
        self.take_back(train_id, pause, reason);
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
            let tag = p.key.as_deref().map_or_else(String::new, |k| format!("#{}", key_tag(k)));
            lines.push(format!(
                "  {:3} {:20} {tag:7} {}  rtt {} ms, {pending} unacked{}",
                p.id,
                p.name,
                self.describe(p.addr),
                p.rtt,
                if p.loading { ", loading" } else { "" }
            ));
        }
        lines.join("\n")
    }

    pub(super) fn console(&mut self, line: &str) {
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
            "net" => {
                log(self.meter.report(self.peers.len()));
                self.meter = Meter::new();
            }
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
            "remove" if self.world.is_some() && !arg.is_empty() => match arg.parse::<u16>() {
                Ok(id) => {
                    let (removed, out) = self.world.as_mut().unwrap().remove_train(id);
                    self.send_world(out);
                    log(match removed {
                        Ok(train) => format!("Removed train {id} ({train})"),
                        Err(e) => e,
                    });
                }
                Err(_) => log("remove <train id> (see trains)"),
            },
            "takeback" if self.world.is_some() && !arg.is_empty() => self.console_takeback(arg),
            "kick" if !arg.is_empty() => self.console_kick(arg),
            "ban" if !arg.is_empty() => self.console_ban(arg),
            "unban" if !arg.is_empty() => {
                let who = split_word(arg).0;
                log(if self.bans.remove(who) { format!("{who} may join again") } else { format!("{who} is not banned") });
            }
            "bans" => {
                let list = self.bans.list();
                log(if list.is_empty() { "Nobody is banned".to_string() } else { list.join("\n") });
            }
            "quit" | "exit" | "stop" => self.running = false,
            "" => {}
            _ => log(HELP),
        }
    }
}

/// Console commands from stdin (a thread; ends quietly when there is no stdin, as under
/// systemd or docker).
pub(super) fn spawn_console(tx: UnboundedSender<Event>) {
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
