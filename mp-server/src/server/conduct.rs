//! Players who hold up others or do nothing: warned, their train taken back, removed
//! (the rules are in moderation.rs).

use std::time::{Duration, Instant};

use mp_proto::{msg, Data};

use super::{log, sanitize, PeerAddr, Server, LOADING_TIMEOUT, MAX_CHAT_LENGTH};
use crate::moderation::{describe_duration, is_local};
use crate::world::traffic::{Fault, Offence};

/// s before a player who does nothing is removed, they are asked whether they are there
const AFK_WARNING: f64 = 120.0;

impl Server {
    // -- moderation ------------------------------------------------------------------------

    /// Players who hold up the others (see `traffic::Offence`): warned, or their train is
    /// taken back; who does it again and again has to wait for the next one.
    pub(super) fn on_offence(&mut self, player: u16, train_id: u16, what: Offence) {
        // who drives has a key (TAKEOVER_REQUEST)
        let Some((addr, name, Some(key))) = self.peers.values().find(|p| p.id == player).map(|p| (p.addr, p.name.clone(), p.key.clone()))
        else {
            return;
        };
        let why = match what {
            Offence::Astray => {
                log(format!("{name} drives train {train_id} where it has no way"));
                let left = self.world.as_ref().map_or(0.0, |w| w.traffic.wrong_way_take_back);
                let left = describe_duration(Duration::from_secs_f64(left));
                self.tell(addr, &format!("Your train is not on its route. Drive back within {left}, or the server takes it back"));
                return;
            }
            Offence::Slow => {
                log(format!("{name} (train {train_id}) drives very slowly: warned"));
                self.tell(addr, "You are driving very slowly and hold up other trains. Drive faster, or the server takes your train back");
                return;
            }
            Offence::Warning(fault) => {
                log(format!("{name} (train {train_id}) {}: warned", does(fault)));
                self.tell(addr, warning(fault));
                return;
            }
            Offence::Fault(fault) => return self.on_fault(addr, &name, &key, train_id, fault),
            Offence::Idle => "doesn't drive on",
            Offence::Stalled => "still doesn't get on",
            Offence::Lost => "is not on its route",
            Offence::TooSlow => "was driven too slowly and held up others",
        };
        log(format!("{name}'s train {train_id} {why}"));
        // what follows a warning that counted already doesn't count again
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

    /// Who drives too fast, past red signals or from the wrong cab again and again is removed, and
    /// can't join for a while.
    fn on_fault(&mut self, addr: PeerAddr, name: &str, key: &str, train_id: u16, fault: Fault) {
        let max = self.cfg.rules.driving_offences;
        if max == 0 {
            return;
        }
        let too_often = self.driving.add(key);
        let count = if too_often { max } else { self.driving.count(key) };
        log(format!("{name} (train {train_id}) {}: offence {count} of {max}", does(fault)));
        if !too_often {
            self.tell(addr, &format!("Offence {count} of {max}: {}. At {max} you are removed from the server", did(fault)));
            return;
        }
        let pause = self.cfg.rules.kick_pause;
        let reason = format!("Removed for reckless driving, last: {}", did(fault));
        if pause.is_zero() {
            return self.kick(addr, &format!("{reason}. You can join again"), false);
        }
        // a local address says nothing about who it is
        let ip = self.ip_of(addr).filter(|&ip| !is_local(ip));
        self.bans.add(ip, Some(key), pause, name, &reason);
        self.kick(addr, &format!("{reason}. You can join again in {}", describe_duration(pause)), true);
    }

    /// The console's `takeback`: the AI drives the train on, and its driver, who stays on the
    /// server, can't take over one for a while. `pause` None: `strike_pause`.
    pub(super) fn take_back(&mut self, train_id: u16, pause: Option<Duration>, reason: &str) {
        let Some(w) = self.world.as_mut() else { return };
        let Some(train) = w.traffic.trains.get(&train_id) else { return log(format!("No train {train_id} on the map (see trains)")) };
        let Some(player) = train.driver else { return log(format!("Nobody drives train {train_id}, the AI has it already")) };
        let Some((addr, name, Some(key))) = self.peers.values().find(|p| p.id == player).map(|p| (p.addr, p.name.clone(), p.key.clone()))
        else {
            return;
        };
        let (ok, out) = w.hand_back(Some(player), train_id);
        self.world_log();
        self.send_world(out);
        if !ok {
            return;
        }
        let wait = self.strikes.block(&key, pause).map(describe_duration);
        let (note, text) = match wait {
            Some(wait) => (format!(", who can't take over a train for {wait}"), format!(". You can take over a train again in {wait}")),
            None => Default::default(),
        };
        log(format!("Train {train_id} taken back from {name}{note}"));
        const SAYS: &str = "The server has taken your train back";
        // a long reason must not push the waiting time out of the message
        let room = MAX_CHAT_LENGTH.saturating_sub(SAYS.len() + ": ".len() + text.len());
        let reason = sanitize(reason, room);
        let colon = if reason.is_empty() { "" } else { ": " };
        self.tell(addr, &format!("{SAYS}{colon}{reason}{text}"));
    }

    /// Removes a player and tells why; its connection is closed. `banned`: the player
    /// can't join again, and isn't offered to.
    pub(super) fn kick(&mut self, addr: PeerAddr, reason: &str, banned: bool) {
        let Some(nonce) = self.peers.get(&addr).map(|p| p.nonce) else { return };
        // the player's channel goes with the player: not reliable, so three times
        for _ in 0..3 {
            self.send(addr, msg::JOIN_REJECT, &Data::new().with("nonce", nonce).with("reason", reason).with("final", banned as i64));
        }
        self.remove_peer(addr, &format!("removed: {reason}"), false);
        if let PeerAddr::Ws(id) = addr {
            self.ws.remove(&id); // closes once everything is written
        }
    }

    /// Players who do nothing for a long time take up a place: asked first, then removed.
    pub(super) fn check_afk(&mut self, now: Instant) {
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
                self.kick(addr, &format!("You did nothing for {time} and were removed to make room for others. You can join again"), false);
            } else if idle >= limit - warning && !peer.loading && !std::mem::replace(&mut peer.afk_warned, true) {
                log(format!("{} seems to be away", peer.name));
                let time = describe_duration(Duration::from_secs_f64(warning));
                self.tell(addr, &format!("Are you still there? If you do nothing, you will be removed in {time}"));
            }
        }
    }
}

/// For the log: "<name> ..."
fn does(fault: Fault) -> &'static str {
    match fault {
        Fault::Speeding => "drives too fast",
        Fault::RedSignal => "passed a red signal",
        Fault::WrongCab => "drives from the wrong cab",
    }
}

/// For the player.
fn did(fault: Fault) -> &'static str {
    match fault {
        Fault::Speeding => "you drove too fast",
        Fault::RedSignal => "you passed a red signal",
        Fault::WrongCab => "you drove from the wrong cab",
    }
}

fn warning(fault: Fault) -> &'static str {
    match fault {
        Fault::Speeding => "You are too fast. Slow down to the speed limit, or it counts as an offence",
        Fault::RedSignal => "Stop at red signals",
        Fault::WrongCab => "You are driving from the wrong cab. Stop and change to the one at the front, or it counts as an offence",
    }
}
