//! What one connection may send: a server without a world on a port of its own, and a
//! WebSocket client that sends too much.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use mp_proto::{encode, msg, Data, PROTOCOL_VERSION};
use mp_server::server::{serve, Config};
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn start() -> String {
    let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let ws_port = free();
    let cfg = Config {
        name: "Limits".into(),
        bind: "127.0.0.1".into(),
        port: 0,
        ws_port,
        max_players: 4,
        max_players_per_address: 1,
        map_name: String::new(),
        password: None,
        web_map: false,
        min_mod_version: "0.9.0".into(),
        map_check: None,
    };
    tokio::spawn(async move { serve(cfg, None).await.unwrap() });
    format!("ws://127.0.0.1:{ws_port}")
}

async fn connect(url: &str) -> Ws {
    for _ in 0..100 {
        if let Ok((ws, _)) = tokio_tungstenite::connect_async(url).await {
            return ws;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no server at {url}");
}

/// Sends `m` up to `n` times: is the connection closed?
async fn closed_after(ws: &mut Ws, m: Message, n: usize) -> bool {
    for _ in 0..n {
        if ws.send(m.clone()).await.is_err() {
            return true;
        }
    }
    loop {
        match tokio::time::timeout(Duration::from_millis(700), ws.next()).await {
            Err(_) => return false, // open, nothing more to say
            Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_)))) => return true,
            Ok(Some(Ok(_))) => {}
        }
    }
}

fn info() -> Message {
    Message::Text(r#"{"type":"info"}"#.into())
}

fn join(nonce: i64) -> Message {
    let d = Data::new()
        .with("nonce", nonce)
        .with("version", PROTOCOL_VERSION)
        .with("playerName", "Carl")
        .with("mapName", "")
        .with("modVersion", "1.0")
        .with("mapCheck", "");
    Message::Binary(encode(msg::JOIN_REQUEST, &d, None).unwrap().into())
}

#[tokio::test]
async fn floods_are_cut_off() {
    let url = start().await;
    let ping = Message::Binary(encode(msg::ACK, &Data::new().with("seq", 1), None).unwrap().into());

    assert!(!closed_after(&mut connect(&url).await, info(), 20).await, "a launcher asking now and then");
    assert!(closed_after(&mut connect(&url).await, info(), 60).await, "queries without end");
    assert!(!closed_after(&mut connect(&url).await, ping.clone(), 3000).await, "the acknowledgements after joining");
    assert!(closed_after(&mut connect(&url).await, ping, 60_000).await, "a flood");
    assert!(closed_after(&mut connect(&url).await, Message::Binary(vec![0; 200_000].into()), 1).await, "a message too large");
    // the server is still there, also for several players from this PC
    let (mut a, mut b) = (connect(&url).await, connect(&url).await);
    assert!(!closed_after(&mut a, join(1), 1).await && !closed_after(&mut b, join(2), 1).await);
    b.send(info()).await.unwrap();
    let answer = loop {
        if let Message::Text(t) = b.next().await.unwrap().unwrap() {
            break t.to_string();
        }
    };
    assert!(answer.contains("\"players\":2"), "{answer}");
}
