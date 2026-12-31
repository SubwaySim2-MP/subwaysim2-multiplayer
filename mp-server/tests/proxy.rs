//! Players behind a reverse proxy: the test is the proxy (127.0.0.1) and says with
//! X-Forwarded-For whom each connection is for.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use mp_proto::{decode, encode, msg, unframe, Data, PROTOCOL_VERSION};
use mp_server::moderation::Rules;
use mp_server::proxy::TrustedProxies;
use mp_server::server::{serve, Config};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const PROXY: &[&str] = &["127.0.0.1"];
/// open connections per address (server/websocket.rs)
const MAX_CONNECTIONS: usize = 16;

/// A server without a world; its WebSocket port.
async fn start(trusted: &[&str], password: Option<&str>) -> u16 {
    let ws_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let cfg = Config {
        name: "Proxy".into(),
        bind: "127.0.0.1".into(),
        port: std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(),
        ws_port,
        max_players: 50,
        rules: Rules { max_players_per_address: 1, ..Rules::default() },
        map_name: String::new(),
        password: password.map(Into::into),
        web_map: true,
        trusted_proxies: TrustedProxies::parse(trusted).unwrap(),
        min_mod_version: "0.9.0".into(),
        map_check: None,
        mods: vec![],
    };
    tokio::spawn(async move { serve(cfg, None).await.unwrap() });
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", ws_port)).await.is_ok() {
            return ws_port;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no server");
}

/// A connection with these X-Forwarded-For lines, or the HTTP status it is turned down with.
async fn connect(port: u16, forwarded: &[&str]) -> Result<Ws, u16> {
    let mut request = format!("ws://127.0.0.1:{port}/berlin-1").into_client_request().unwrap();
    for value in forwarded {
        request.headers_mut().append("X-Forwarded-For", value.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((ws, _)) => Ok(ws),
        Err(tungstenite::Error::Http(answer)) => Err(answer.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

async fn ask(ws: &mut Ws, request: Value) -> Value {
    ws.send(Message::Text(request.to_string().into())).await.unwrap();
    loop {
        if let Message::Text(t) = ws.next().await.unwrap().unwrap() {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

/// Logs in over a connection of its own: None, or the error.
async fn login(port: u16, forwarded: &[&str], password: &str) -> Option<String> {
    let mut ws = connect(port, forwarded).await.unwrap();
    let nonce = ask(&mut ws, json!({"type": "challenge"})).await["nonce"].as_str().unwrap().to_string();
    let answer = ask(&mut ws, json!({"type": "auth", "proof": mp_proto::auth::proof(password, &nonce)})).await;
    (answer["ok"] != true).then(|| answer["error"].as_str().unwrap().to_string())
}

/// Joins: None, or why not.
async fn join(ws: &mut Ws) -> Option<String> {
    let d = Data::new()
        .with("nonce", 1)
        .with("version", PROTOCOL_VERSION)
        .with("playerName", "Carl")
        .with("mapName", "")
        .with("modVersion", "1.0")
        .with("mapCheck", "");
    ws.send(Message::Binary(encode(msg::JOIN_REQUEST, &d, None).unwrap().into())).await.unwrap();
    loop {
        let Message::Binary(b) = ws.next().await.unwrap().unwrap() else { continue };
        match decode(unframe(&b).unwrap()).unwrap() {
            (msg::JOIN_ACCEPT, ..) => return None,
            (msg::JOIN_REJECT, _, d) => return Some(d.str("reason").to_string()),
            _ => {}
        }
    }
}

#[tokio::test]
async fn wrong_passwords_lock_out_one_player() {
    let port = start(PROXY, Some("right")).await;
    for i in 0..5 {
        // whatever the client writes in front, the proxy's entry counts
        let forged = format!("198.51.100.{i}, 203.0.113.7");
        assert_eq!(login(port, &[&forged], "wrong").await.as_deref(), Some("wrong password"));
    }
    for locked in [&["203.0.113.7"][..], &["203.0.113.8, 203.0.113.7"], &["203.0.113.8", "203.0.113.7:4000"], &["::ffff:203.0.113.7, 127.0.0.1"]] {
        let e = login(port, locked, "right").await.expect("locked");
        assert!(e.contains("too many wrong passwords"), "{locked:?}: {e}");
    }
    for other in [&["203.0.113.8"][..], &["203.0.113.7, 203.0.113.8"], &["2001:db8::7"], &["203.0.113.7, unknown"], &[]] {
        assert_eq!(login(port, other, "right").await, None, "{other:?}");
    }
}

#[tokio::test]
async fn the_header_counts_only_from_trusted_proxies() {
    for trusted in [&[][..], &["172.18.0.0/16"]] {
        let port = start(trusted, Some("right")).await;
        for i in 0..5 {
            assert_eq!(login(port, &[&format!("203.0.113.{i}")], "wrong").await.as_deref(), Some("wrong password"));
        }
        let e = login(port, &["203.0.113.99"], "right").await.expect("a new address in the header doesn't help");
        assert!(e.contains("too many wrong passwords"), "{e}");
    }
}

#[tokio::test]
async fn without_a_header_the_proxy_counts() {
    let port = start(PROXY, Some("right")).await;
    for _ in 0..5 {
        login(port, &[], "wrong").await.expect("wrong");
    }
    assert!(login(port, &["203.0.113.7, nonsense"], "right").await.is_some(), "neither does a broken one let anybody past");
    assert_eq!(login(port, &["203.0.113.7"], "right").await, None, "who has a header isn't held up");
}

#[tokio::test]
async fn connections_are_limited_per_player() {
    let port = start(PROXY, None).await;
    let mut open = Vec::new();
    for i in 0..MAX_CONNECTIONS {
        open.push(connect(port, &[&format!("198.51.100.{i}, 203.0.113.7")]).await.expect("one of the first"));
    }
    assert_eq!(connect(port, &["203.0.113.7"]).await.err(), Some(429));
    assert_eq!(connect(port, &["203.0.113.8, 203.0.113.7"]).await.err(), Some(429), "forged");
    // the live map's page too
    let mut page = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    page.write_all(b"GET / HTTP/1.1\r\nHost: a\r\nX-Forwarded-For: 203.0.113.7\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    page.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 429 "), "{answer}");

    let mut other = connect(port, &["203.0.113.8"]).await.expect("another player");
    assert_eq!(ask(&mut other, json!({"type": "info"})).await["type"], "info");
    // of IPv6 the network
    for i in 0..MAX_CONNECTIONS {
        open.push(connect(port, &[&format!("2001:db8:1:2::{i:x}")]).await.expect("one of the first"));
    }
    assert_eq!(connect(port, &["2001:db8:1:2:ffff::1"]).await.err(), Some(429));
    assert!(connect(port, &["2001:db8:1:3::1"]).await.is_ok());
    // nobody known: the proxy, a local address
    for _ in 0..MAX_CONNECTIONS + 4 {
        open.push(connect(port, &[]).await.expect("no limit"));
    }
    drop(open);
    for _ in 0..100 {
        if connect(port, &["203.0.113.7"]).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("closed connections still count");
}

#[tokio::test]
async fn players_are_limited_per_address() {
    let port = start(PROXY, None).await;
    let (mut a, mut b, mut c) =
        (connect(port, &["203.0.113.7"]).await.unwrap(), connect(port, &["203.0.113.8, 203.0.113.7"]).await.unwrap(), connect(port, &["203.0.113.8"]).await.unwrap());
    assert_eq!(join(&mut a).await, None);
    let e = join(&mut b).await.expect("a second one from there");
    assert!(e.contains("Too many players from your address"), "{e}");
    assert_eq!(join(&mut c).await, None);
    let (mut d, mut e) = (connect(port, &[]).await.unwrap(), connect(port, &[]).await.unwrap());
    assert!(join(&mut d).await.is_none() && join(&mut e).await.is_none(), "without a header as before: no limit for a proxy");
}
