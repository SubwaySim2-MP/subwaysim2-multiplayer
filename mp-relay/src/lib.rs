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
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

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
    let (scheme, rest) = split_scheme(text);
    format!("{}://{rest}", scheme.as_deref().unwrap_or("ws"))
}

/// The scheme of an address, if it has one, and the rest. `https` is `wss` and `http` is `ws`:
/// a live map's address, copied from the browser, is that of its server.
pub fn split_scheme(text: &str) -> (Option<String>, &str) {
    let Some((scheme, rest)) = text.trim().split_once("://") else { return (None, text.trim()) };
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "https" => "wss".to_string(),
        "http" => "ws".to_string(),
        s => s.to_string(),
    };
    (Some(scheme), rest)
}

pub type Connection = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Open a WebSocket connection to a server, or say in a player's words why not.
pub async fn connect(url: &str, timeout: Duration) -> Result<Connection, String> {
    // no waiting to fill packets (Nagle), with TLS neither
    let connecting = tokio_tungstenite::connect_async_with_config(url, None, true);
    match tokio::time::timeout(timeout, connecting).await {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(e)) => Err(explain(url, &e)),
        Err(_) => Err("no answer".into()),
    }
}

fn explain(url: &str, e: &tungstenite::Error) -> String {
    use tungstenite::Error;
    let tls = url.starts_with("wss:");
    match e {
        Error::Http(answer) => {
            let location = answer.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or("");
            explain_status(tls, answer.status().as_u16(), location)
        }
        Error::Io(e) => explain_io(tls, e.kind(), &e.to_string()),
        Error::Tls(e) => explain_tls(&e.to_string()),
        Error::Url(tungstenite::error::UrlError::UnsupportedUrlScheme) => "the address must start with ws:// or wss://".into(),
        // no HTTP came back, or nothing at all
        Error::Protocol(_) | Error::ConnectionClosed if tls => format!("no server at this address ({e})"),
        Error::Protocol(_) | Error::ConnectionClosed => format!("no server at this address, or it needs wss:// ({e})"),
        e => e.to_string(),
    }
}

/// An HTTP answer instead of a WebSocket connection: from a reverse proxy, or another web server.
fn explain_status(tls: bool, status: u16, location: &str) -> String {
    match status {
        300..=399 => {
            let to: String = location.chars().filter(|c| !c.is_control()).take(200).collect();
            match split_scheme(&to) {
                (Some(scheme), rest) => format!("the server has another address: {scheme}://{rest} (HTTP {status})"),
                _ => format!("wrong path in the address? The web server there points to \"{to}\" (HTTP {status})"),
            }
        }
        400 if !tls => "the web server there refused the connection, the address probably needs wss:// (HTTP 400)".into(),
        401 | 403 => format!("the web server there doesn't let you in (HTTP {status})"),
        404 => "no server at this address: check the path, the part after the host name (HTTP 404)".into(),
        429 => "too many connections from your address: close other launchers and live maps, then try again (HTTP 429)".into(),
        502..=504 => format!("the server is down; only the web server in front of it answers (HTTP {status})"),
        _ => format!("there is a web server at this address, but no multiplayer server (HTTP {status})"),
    }
}

fn explain_io(tls: bool, kind: std::io::ErrorKind, text: &str) -> String {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset, UnexpectedEof};
    match kind {
        ConnectionRefused => "connection refused (server down or WebSocket port closed)".into(),
        // 11001: Windows, in the language of the system
        _ if text.contains("os error 11001") || text.contains("failed to lookup address") => "unknown host name: check the address".into(),
        ConnectionReset | ConnectionAborted | UnexpectedEof if tls => explain_tls(text),
        ConnectionReset | ConnectionAborted | UnexpectedEof => format!("the server closed the connection at once ({text})"),
        _ => text.to_string(),
    }
}

fn explain_tls(text: &str) -> String {
    // Windows: CERT_E_... are 0x800B0101 to 0x800B0114, their texts are in the system's language
    let code = text.rsplit_once("os error ").and_then(|(_, n)| n.trim_end_matches(')').parse::<i32>().ok());
    let certificate = code.is_some_and(|c| (0x800B_0101..=0x800B_0114).contains(&(c as u32))) || text.contains("certificate");
    if certificate {
        format!("the server's certificate is not valid for this address: tell whoever runs the server, and check your PC's date ({text})")
    } else {
        format!("no encrypted connection: a server without a web server in front of it needs ws:// instead of wss:// ({text})")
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
    let mut ws = match connect(&url, CONNECT_TIMEOUT).await {
        Ok(ws) => ws,
        Err(e) => return close(format!("cannot connect to {url}: {e}")),
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(server_url(" example.org:47820 "), "ws://example.org:47820");
        assert_eq!(server_url("WSS://example.org/berlin-1"), "wss://example.org/berlin-1");
        assert_eq!(server_url("https://example.org/berlin-1/"), "wss://example.org/berlin-1/");
        assert_eq!(server_url("http://example.org:47820/"), "ws://example.org:47820/");
    }

    #[test]
    fn errors_say_what_to_do() {
        let has = |text: String, what: &str| assert!(text.contains(what), "{text}");
        for status in [502, 503, 504] {
            has(explain_status(true, status, ""), "the server is down");
        }
        has(explain_status(true, 404, ""), "check the path");
        has(explain_status(true, 429, ""), "too many connections");
        has(explain_status(false, 400, ""), "needs wss://");
        has(explain_status(true, 400, ""), "no multiplayer server (HTTP 400)");
        has(explain_status(true, 200, ""), "no multiplayer server");
        has(explain_status(false, 308, "https://example.org/berlin-1"), "another address: wss://example.org/berlin-1 ");
        has(explain_status(true, 301, "/berlin-1/\u{7}"), "points to \"/berlin-1/\"");
        assert!(explain_status(true, 301, &"x".repeat(9999)).len() < 400);
        has(explain_tls("native-tls error: Der Zertifikatname ... (os error -2146762481)"), "certificate is not valid");
        has(explain_tls("native-tls error: certificate verify failed"), "certificate is not valid");
        has(explain_tls("native-tls error: ... (os error -2146893048)"), "ws:// instead of wss://");
        has(explain_io(false, std::io::ErrorKind::Other, "Der angegebene Host ist unbekannt. (os error 11001)"), "unknown host");
    }

    /// What a web server that is no multiplayer server, or one that closes at once, leads to.
    #[tokio::test]
    async fn errors_of_real_connections() {
        async fn answer(bytes: &'static [u8], scheme: &str) -> String {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("{scheme}://{}/x", listener.local_addr().unwrap());
            tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                let _ = s.read(&mut [0; 4096]).await;
                let _ = s.write_all(bytes).await;
                let _ = s.shutdown().await;
            });
            connect(&url, Duration::from_secs(5)).await.err().expect("no server")
        }
        let e = answer(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n", "ws").await;
        assert!(e.contains("the server is down"), "{e}");
        let e = answer(b"HTTP/1.1 301 Moved\r\nLocation: https://a.example/b\r\nContent-Length: 0\r\n\r\n", "ws").await;
        assert!(e.contains("wss://a.example/b"), "{e}");
        let e = answer(b"\x15\x03\x01\x00\x02\x02\x46", "ws").await; // a TLS alert
        assert!(e.contains("needs wss://"), "{e}");
        let e = answer(b"HTTP/1.1 400 Bad Request\r\n\r\n", "wss").await;
        assert!(e.contains("ws:// instead of wss://"), "{e}");
        let e = answer(b"", "ws").await;
        assert!(e.contains("no server at this address") || e.contains("closed the connection at once"), "{e}");
        let e = connect("ftp://127.0.0.1/", Duration::from_secs(5)).await.err().unwrap();
        assert!(e.contains("must start with ws://"), "{e}");
        let e = connect("ws://no-such-host.invalid/", Duration::from_secs(30)).await.err().unwrap();
        assert!(e.contains("unknown host name"), "{e}");
    }
}
