//! WebSocket connections: accepting and writing, login, and what launchers and the live map
//! ask for.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{Sink, SinkExt, StreamExt};
use mp_proto::PROTOCOL_VERSION;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

use super::{bucket, log, Event, Peer, PeerAddr, Server, WsPeer, LIMIT_DATAGRAMS, LIMIT_JOINS, LIMIT_QUERIES};
use crate::moderation::{Bucket, Connections};
use crate::web;
use crate::world::traffic::State;
use crate::world::weather_name;

/// browsers asking for the live map within this time get the same answer
const LIVE_CACHE: Duration = Duration::from_millis(400);
/// open WebSocket connections per address (launchers, relays, browsers)
const MAX_CONNECTIONS: usize = 16;
/// Every connection gets a WebSocket ping this often. Proxies close one that is silent for a
/// while (nginx: 60 s without a word from the server), as one is on a server without traffic or
/// with the live map in a hidden tab. Launchers, relays and browsers answer by themselves.
const PING_INTERVAL: Duration = Duration::from_secs(20);
/// the largest WebSocket message taken; the largest datagram has 16 KB
const MAX_MESSAGE: usize = 64 * 1024;

impl Server {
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
        if self.password_lock.is_locked(ip) {
            return json!({"type": "auth", "ok": false, "error": "too many wrong passwords: wait a minute"});
        }
        let auth = self.ws_auth.entry(id).or_default();
        let (Some(nonce), Some(proof)) = (auth.nonce.take(), request.get("proof").and_then(Value::as_str)) else {
            return json!({"type": "auth", "ok": false, "error": "ask for a challenge first"});
        };
        if mp_proto::auth::verify(&password, &nonce, proof) {
            auth.ok = true;
            self.password_lock.logged_in(ip);
            log(format!("WebSocket {id} from {ip} logged in"));
            json!({"type": "auth", "ok": true})
        } else {
            let failures = self.password_lock.failed(ip);
            log(format!("WebSocket {id} from {ip}: wrong password ({failures} in a row)"));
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

    pub(super) fn on_query(&mut self, id: u64, text: &str) {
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
}

pub(super) async fn accept_ws(listener: TcpListener, tx: UnboundedSender<Event>, web_map: bool) {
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
            let mut writer = tokio::spawn(write_ws(sink, orx, queued, PING_INTERVAL));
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

/// Writes a player's messages; those that wait together go out in one go. Pings now and then.
async fn write_ws<S: Sink<Message> + Unpin>(mut sink: S, mut rx: UnboundedReceiver<Message>, queued: Arc<AtomicUsize>, ping_every: Duration) {
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + ping_every, ping_every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let m = tokio::select! {
            m = rx.recv() => m,
            _ = ping.tick() => {
                if sink.send(Message::Ping(Default::default())).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let Some(m) = m else { break };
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

#[cfg(test)]
mod tests {
    use super::*;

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
        write_ws(futures_util::sink::drain().sink_map_err(|_| ()), rx, queued.clone(), PING_INTERVAL).await;
        assert_eq!(queued.load(Ordering::Relaxed), 0, "all written");
    }

    #[tokio::test]
    async fn silent_connections_are_pinged() {
        let (tx, rx) = mpsc::unbounded_channel();
        let (out, mut written) = mpsc::unbounded_channel();
        let sink = Box::pin(futures_util::sink::unfold(out, |out, m: Message| async move { out.send(m).map(|()| out) }));
        let writer = tokio::spawn(write_ws(sink, rx, Arc::new(AtomicUsize::new(1)), Duration::from_millis(50)));
        assert!(matches!(written.recv().await, Some(Message::Ping(_))));
        assert!(matches!(written.recv().await, Some(Message::Ping(_))), "again and again");
        tx.send(Message::Text("x".into())).unwrap();
        while !matches!(written.recv().await.expect("the message, between the pings"), Message::Text(_)) {}
        drop(tx);
        tokio::time::timeout(Duration::from_secs(5), writer).await.expect("ends with the connection").unwrap();
    }
}
