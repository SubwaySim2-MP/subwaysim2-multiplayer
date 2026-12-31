//! Datagrams: sending, the reliable channel, receiving.

use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mp_proto::{decode, encode, msg, seq_diff, unframe, Data};
use serde_json::json;
use tokio::net::UdpSocket;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::Message;

use super::{log, Event, PeerAddr, Pending, Server, HEARD_GAP, RELIABLE_WINDOW, RESEND_INTERVAL, RESEND_MAX, RESEND_MIN, SILENT_AFTER, WS_BACKLOG};
use crate::world::Out;

/// Seconds until a reliable message is sent again after `tries` resends, for a ping in ms
/// (0: unknown): soon after the ACK should have come, then ever more rarely.
pub(super) fn resend_after(rtt: i64, tries: u32) -> f64 {
    let first = if rtt <= 0 { RESEND_INTERVAL } else { (rtt as f64 * 0.002 + 0.05).clamp(RESEND_MIN, RESEND_MAX) };
    (first * f64::from(1u32 << tries.min(8))).min(RESEND_MAX)
}

/// Is there no point in sending a message again, last sent at `sent`? Nothing was heard of the
/// player since: a game that loads the map stands still and can't acknowledge anything, with
/// hundreds of messages waiting for it. One that runs sends at least a ping a second, so the
/// first resends don't wait for a sign of it. (The oldest message still goes out now and then.)
pub(super) fn is_silent(loading: bool, tries: u32, last_recv: Instant, sent: Instant) -> bool {
    (loading || tries >= SILENT_AFTER) && last_recv <= sent
}

/// Positions that the next message of the kind replaces anyway.
fn is_position(t: u8) -> bool {
    matches!(t, msg::TRAIN_STATES | msg::TRAIN_MOTION | msg::AVATARS)
}

impl Server {
    // -- sending ---------------------------------------------------------------------------

    pub(super) fn send_raw(&mut self, addr: PeerAddr, datagram: &[u8]) {
        let result = match addr {
            PeerAddr::Udp(a) => self.udp.try_send_to(datagram, a).map(|_| ()).map_err(|e| e.to_string()),
            PeerAddr::Ws(id) => match self.ws.get(&id) {
                Some(p) => p.send(Message::Binary(datagram.to_vec().into())),
                None => Err("connection closed".into()),
            },
        };
        match result {
            Ok(()) => {
                self.stats.sent += 1;
                let queued = match addr {
                    PeerAddr::Udp(_) => 0,
                    PeerAddr::Ws(id) => self.ws.get(&id).map_or(0, |p| p.queued.load(Ordering::Relaxed)),
                };
                self.meter.sent(datagram, queued);
            }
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

    pub(super) fn send(&mut self, addr: PeerAddr, t: u8, data: &Data) {
        if is_position(t) && self.is_behind(addr) {
            self.stats.skipped += 1;
            return;
        }
        match encode(t, data, None) {
            Ok(d) => self.send_raw(addr, &d),
            Err(e) => log(format!("Cannot encode {}: {e}", mp_proto::name(t))),
        }
    }

    pub(super) fn send_reliable(&mut self, addr: PeerAddr, t: u8, data: Data) {
        let heard = self.peers.get(&addr).map_or(Duration::ZERO, |p| p.heard);
        let channel = self.channels.entry(addr).or_default();
        let seq = channel.next_send;
        match encode(t, &data, Some(seq)) {
            Ok(d) => {
                channel.next_send = seq.wrapping_add(1);
                channel.pending.insert(seq, Pending { t, data, sent: Instant::now(), tries: 0, heard });
                self.send_raw(addr, &d);
            }
            // takes no number: the player would wait for it, and get nothing after it
            Err(e) => log(format!("Cannot encode {}: {e}", mp_proto::name(t))),
        }
    }

    pub(super) fn peer_addrs(&self) -> Vec<PeerAddr> {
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

    pub(super) fn broadcast_reliable(&mut self, t: u8, data: &Data) {
        for addr in self.peer_addrs() {
            self.send_reliable(addr, t, data.clone());
        }
    }

    pub(super) fn send_world(&mut self, out: Vec<Out>) {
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

    pub(super) fn world_log(&mut self) {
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
                if let Some(left) = self.udp_refused.refuse(a.ip()) {
                    let more = if left == 0 { " (others are not logged for up to an hour)" } else { "" };
                    log(format!("Ignoring UDP from {a}: the server has a password, players connect with the launcher{more}"));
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
                    log(format!("Closed WebSocket {id} from {}: game traffic without logging in", p.from));
                }
                false
            }
        }
    }

    /// Does the player at this address have the server's mods? A game on the server's own PC is
    /// not asked: it can join without the launcher, which is what looks at them.
    pub(super) fn check_mods(&mut self, addr: PeerAddr) -> Result<(), String> {
        if self.cfg.mods.is_empty() {
            return Ok(());
        }
        match addr {
            PeerAddr::Udp(a) if a.ip().is_loopback() || self.own_address(a.ip()) => Ok(()),
            PeerAddr::Udp(_) => Err("This server checks your mods: join with the multiplayer launcher".into()),
            PeerAddr::Ws(id) => self.ws_auth.get(&id).and_then(|a| a.mods.clone()).unwrap_or_else(|| {
                Err("This server checks your mods, and your multiplayer launcher is too old for that: install the current one".into())
            }),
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

    pub(super) fn on_datagram(&mut self, addr: PeerAddr, datagram: &[u8]) {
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
        self.meter.received(datagram);
        if let Some(peer) = self.peers.get_mut(&addr) {
            let now = Instant::now();
            peer.heard += now.saturating_duration_since(peer.last_recv).min(HEARD_GAP);
            peer.last_recv = now;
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
}

pub(super) async fn recv_udp(udp: Arc<UdpSocket>, tx: UnboundedSender<Event>) {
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

#[cfg(test)]
mod tests {
    use super::super::messages::free_id;
    use super::super::{Channel, UNCONFIRMED_MESSAGES};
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

    #[test]
    fn who_confirms_nothing_is_given_up() {
        let message = |heard: u64| Pending { t: msg::CHAT, data: Data::new(), sent: Instant::now(), tries: 0, heard: Duration::from_secs(heard) };
        let s = Duration::from_secs;
        let mut ch = Channel::default();
        assert!(!ch.is_unconfirmed(s(1000)), "nothing waits");
        ch.pending.insert(65535, message(100));
        ch.pending.insert(0, message(125));
        assert!(!ch.is_unconfirmed(s(130)) && ch.is_unconfirmed(s(131)));
        ch.pending.remove(&65535);
        assert!(!ch.is_unconfirmed(s(131)), "the oldest one has arrived");
        ch.pending.extend((1..=UNCONFIRMED_MESSAGES as u16).map(|n| (n, message(125))));
        assert!(ch.is_unconfirmed(s(125)), "too many");
    }

    #[test]
    fn ids_in_use_are_left_out() {
        let used = |id: u16| matches!(id, 1 | 2 | 65535);
        assert_eq!(free_id(7, used), 7);
        assert_eq!(free_id(65535, used), 3, "from the start again, 0 is the server");
        assert_eq!(free_id(0, used), 3);
    }

    #[test]
    fn only_silent_players_wait_for_resends() {
        let sent = Instant::now();
        let (before, after) = (sent, sent + Duration::from_millis(1));
        assert!(!is_silent(false, 0, before, sent), "a lost message is sent again at once, whatever was heard");
        assert!(!is_silent(false, SILENT_AFTER - 1, before, sent));
        assert!(is_silent(false, SILENT_AFTER, before, sent), "not a word for seconds");
        assert!(!is_silent(false, SILENT_AFTER, after, sent), "it is there: the message was lost");
        assert!(is_silent(true, 0, before, sent), "the map loads");
        assert!(!is_silent(true, 9, after, sent), "it has loaded: everything at once");
        // until then a player who is there has pinged
        assert!((0..SILENT_AFTER).map(|n| resend_after(100, n)).sum::<f64>() > 1.5);
    }
}
