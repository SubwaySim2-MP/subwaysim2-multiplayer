//! Relay on the player's PC: the game's UDP traffic <-> a server anywhere over WebSocket.
//! Used by the `mp-relay` command line program and by the launcher.
//!
//! The game's `Network` module cannot connect to an address: it broadcasts DISCOVER to the
//! server port on the LAN and talks to whoever answers. The relay listens on that port on
//! the player's PC, so the game finds it like a LAN server, and passes every datagram
//! through a WebSocket connection to the server, unchanged: one binary message per
//! datagram, length prefix included. The answers go back to the game from the same port.
//!
//! One WebSocket connection per game address (the game's socket), opened by its first
//! datagram and closed when the game has been quiet for IDLE_TIMEOUT. While it connects,
//! datagrams wait in a queue. The protocol (join, reliable channel, ...) is end to end
//! between game and server; the relay knows nothing about it.
//!
//! The broadcast may not arrive, not even on the same PC. Who knows the game's address (the
//! launcher) can have the relay call it: it sends the game a DISCOVER from its port, and a mod
//! that has found no server yet answers with its own, as if the relay had heard the broadcast.
//!
//! `local_only`: only datagrams from this PC are relayed (the game's broadcast also
//! reaches other PCs on the LAN, which may run a relay of their own).
//!
//! `password`: the relay logs in on each new connection (`login`, see mp_proto::auth)
//! before the game's datagrams go through. A server that wants a password the relay does
//! not have answers the first datagram with an error and closes: the session reports it.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use mp_proto::{encode, msg, unframe, Data, HEADER, PROTOCOL_VERSION};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

/// Longer than the server waits for a game that loads the map: closed before, the game would
/// come back over a new connection that the server doesn't know as its player.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(mp_proto::LOADING_TIMEOUT as u64 + 30);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// the server's WebSocket address (`ws://host:port`, `wss://...`; without a scheme: ws)
    pub server: String,
    /// UDP port the game broadcasts to
    pub port: u16,
    pub bind: String,
    /// relay only datagrams from this PC
    pub local_only: bool,
    /// the server's password (None: an open server)
    pub password: Option<String>,
}

/// What happens, for a log or a status line.
#[derive(Debug, Clone)]
pub enum RelayEvent {
    Listening(SocketAddr),
    /// a game's first datagram: connecting to the server for it
    Connecting(SocketAddr),
    Connected(SocketAddr),
    /// session over, with the reason
    Closed(SocketAddr, String),
    /// datagrams from another PC, not relayed (local_only; reported once per address)
    Ignored(SocketAddr),
}

impl std::fmt::Display for RelayEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelayEvent::Listening(a) => write!(f, "Relay on UDP {a}"),
            RelayEvent::Connecting(g) => write!(f, "Game {g}: connecting to the server"),
            RelayEvent::Connected(g) => write!(f, "Game {g}: connected to the server"),
            RelayEvent::Closed(g, why) => write!(f, "Game {g}: session closed ({why})"),
            RelayEvent::Ignored(a) => write!(f, "Ignoring datagrams from {a} (another PC)"),
        }
    }
}

/// The next JSON text message on a connection (binary messages before it are skipped).
async fn next_json<S>(stream: &mut S) -> Result<serde_json::Value, String>
where
    S: Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    while let Some(m) = stream.next().await {
        match m {
            Ok(Message::Text(t)) => return serde_json::from_str(&t).map_err(|e| format!("bad answer: {e}")),
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("the server closed the connection".into())
}

/// Log in with the server's password on an open connection (challenge, then the proof).
pub async fn login<W>(ws: &mut W, password: &str) -> Result<(), String>
where
    W: Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let text = |v: serde_json::Value| Message::Text(v.to_string().into());
    let step = async {
        ws.send(text(serde_json::json!({"type": "challenge"}))).await.map_err(|e| e.to_string())?;
        let challenge = next_json(ws).await?;
        let nonce = challenge
            .get("nonce")
            .and_then(|n| n.as_str())
            .ok_or_else(|| "the server sent no challenge (an older server?)".to_string())?
            .to_string();
        let proof = mp_proto::auth::proof(password, &nonce);
        ws.send(text(serde_json::json!({"type": "auth", "proof": proof}))).await.map_err(|e| e.to_string())?;
        let answer = next_json(ws).await?;
        if answer.get("ok").and_then(|b| b.as_bool()) == Some(true) {
            Ok(())
        } else {
            Err(answer.get("error").and_then(|e| e.as_str()).unwrap_or("login refused").to_string())
        }
    };
    tokio::time::timeout(CONNECT_TIMEOUT, step).await.map_err(|_| "no answer to the login".to_string())?
}

pub fn server_url(text: &str) -> String {
    let text = text.trim();
    if text.contains("://") {
        text.to_string()
    } else {
        format!("ws://{text}")
    }
}

/// A datagram of the multiplayer protocol (other traffic on the port is dropped).
pub fn is_ours(datagram: &[u8]) -> bool {
    unframe(datagram).is_ok_and(|b| b.first() == Some(&HEADER))
}

/// The addresses of this PC's network interfaces (and loopback).
pub fn local_addresses() -> HashSet<IpAddr> {
    let mut set: HashSet<IpAddr> = if_addrs::get_if_addrs()
        .map(|v| v.into_iter().map(|i| i.ip()).collect())
        .unwrap_or_default();
    set.insert(IpAddr::from([127, 0, 0, 1]));
    set
}

enum Ev {
    FromGame(SocketAddr, Vec<u8>),
    Closed(SocketAddr, u64),
}

struct Session {
    id: u64,
    tx: UnboundedSender<Vec<u8>>,
    last: Instant,
}

#[allow(clippy::too_many_arguments)]
async fn session(
    id: u64,
    url: String,
    password: Option<String>,
    game: SocketAddr,
    udp: Arc<UdpSocket>,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    internal: UnboundedSender<Ev>,
    events: UnboundedSender<RelayEvent>,
) {
    let close = |why: String| {
        let _ = events.send(RelayEvent::Closed(game, why));
        let _ = internal.send(Ev::Closed(game, id));
    };
    let mut ws = match tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url.as_str())).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => return close(format!("cannot connect to {url}: {e}")),
        Err(_) => return close(format!("no answer from {url}")),
    };
    if let tokio_tungstenite::MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_nodelay(true);
    }
    if let Some(pw) = &password {
        if let Err(e) = login(&mut ws, pw).await {
            return close(format!("login failed: {e}"));
        }
    }
    let _ = events.send(RelayEvent::Connected(game));
    let (mut sink, mut stream) = ws.split();
    let (mut up, mut down) = (0u64, 0u64);
    let why = loop {
        tokio::select! {
            d = rx.recv() => match d {
                Some(d) => {
                    // everything that waits goes out in one go
                    let mut next = Some(d);
                    let mut sent = true;
                    while let Some(d) = next.filter(|_| sent) {
                        up += 1;
                        sent = sink.feed(Message::Binary(d.into())).await.is_ok();
                        next = rx.try_recv().ok();
                    }
                    if !sent || sink.flush().await.is_err() {
                        break "connection to the server lost".to_string();
                    }
                }
                None => break "game quiet or relay stopped".to_string(),
            },
            m = stream.next() => match m {
                Some(Ok(Message::Binary(b))) => {
                    down += 1;
                    let _ = udp.send_to(&b, game).await;
                }
                Some(Ok(Message::Text(t))) => {
                    // the server's only text message in a session: an error before it closes
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
                        break format!("server: {e}");
                    }
                }
                Some(Ok(Message::Close(_))) | None => break "the server closed the connection".to_string(),
                Some(Err(e)) => break format!("connection error: {e}"),
                Some(Ok(_)) => {}
            },
        }
    };
    let _ = sink.close().await;
    close(format!("{why}; {up} datagrams to the server, {down} back"));
}

/// The next address to call; waits forever without a caller.
async fn next_call(calls: &mut Option<UnboundedReceiver<SocketAddr>>) -> SocketAddr {
    if let Some(rx) = calls {
        if let Some(game) = rx.recv().await {
            return game;
        }
    }
    *calls = None;
    std::future::pending().await
}

/// Run until `stop` turns true. `calls`: addresses of games to call, see above. Errors only
/// when the UDP port cannot be opened.
pub async fn run(
    cfg: RelayConfig,
    events: UnboundedSender<RelayEvent>,
    mut calls: Option<UnboundedReceiver<SocketAddr>>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), String> {
    let url = server_url(&cfg.server);
    let addr = format!("{}:{}", cfg.bind, cfg.port);
    let udp = UdpSocket::bind(&addr).await.map_err(|e| {
        format!("Could not open UDP port {}: {e} (is a server or another relay running on this PC?)", cfg.port)
    })?;
    let _ = udp.set_broadcast(true);
    let udp = Arc::new(udp);
    let _ = events.send(RelayEvent::Listening(udp.local_addr().map_err(|e| e.to_string())?));

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Ev>();
    let reader = {
        let udp = udp.clone();
        let ev_tx = ev_tx.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            loop {
                match udp.recv_from(&mut buf).await {
                    Ok((n, from)) => {
                        if ev_tx.send(Ev::FromGame(from, buf[..n].to_vec())).is_err() {
                            return;
                        }
                    }
                    // Windows: ICMP "port unreachable" of a closed game socket
                    Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
                }
            }
        })
    };

    let call = encode(msg::DISCOVER, &Data::new().with("nonce", 0).with("version", PROTOCOL_VERSION), None)
        .map_err(|e| e.to_string())?;
    let mut local = local_addresses();
    let mut local_checked = Instant::now();
    let mut ignored: HashSet<SocketAddr> = HashSet::new();
    let mut sessions: HashMap<SocketAddr, Session> = HashMap::new();
    let mut next_id = 1u64;
    let mut check = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = stop.changed() => {
                if *stop.borrow() {
                    break;
                }
            }
            game = next_call(&mut calls) => {
                let _ = udp.send_to(&call, game).await;
            }
            ev = ev_rx.recv() => match ev {
                Some(Ev::FromGame(from, d)) => {
                    if !is_ours(&d) {
                        continue;
                    }
                    if cfg.local_only && !local.contains(&from.ip()) {
                        // a new interface address (VPN, DHCP)? look again, at most every 5 s
                        if local_checked.elapsed() > Duration::from_secs(5) {
                            local = local_addresses();
                            local_checked = Instant::now();
                        }
                        if !local.contains(&from.ip()) {
                            if ignored.insert(from) {
                                let _ = events.send(RelayEvent::Ignored(from));
                            }
                            continue;
                        }
                    }
                    let s = sessions.entry(from).or_insert_with(|| {
                        let (tx, rx) = mpsc::unbounded_channel();
                        let id = next_id;
                        next_id += 1;
                        let _ = events.send(RelayEvent::Connecting(from));
                        tokio::spawn(session(id, url.clone(), cfg.password.clone(), from, udp.clone(), rx, ev_tx.clone(), events.clone()));
                        Session { id, tx, last: Instant::now() }
                    });
                    s.last = Instant::now();
                    let _ = s.tx.send(d); // waits in the channel while the connection opens
                }
                Some(Ev::Closed(game, id)) => {
                    if sessions.get(&game).is_some_and(|s| s.id == id) {
                        sessions.remove(&game);
                    }
                }
                None => break,
            },
            _ = check.tick() => {
                let now = Instant::now();
                // dropping a session's sender ends it
                sessions.retain(|_, s| now.duration_since(s.last) < IDLE_TIMEOUT);
            }
        }
    }
    reader.abort();
    sessions.clear();
    tokio::time::sleep(Duration::from_millis(200)).await; // let the sessions close cleanly
    Ok(())
}
