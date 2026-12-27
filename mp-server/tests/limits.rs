//! What one connection may send: a server without a world on a port of its own, and a
//! WebSocket client that sends too much.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use mp_proto::{decode, encode, msg, unframe, Data, PROTOCOL_VERSION};
use mp_server::moderation::Rules;
use mp_server::server::{serve, Config};
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn start(afk_kick: f64) -> String {
    let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let ws_port = free();
    let cfg = Config {
        name: "Limits".into(),
        bind: "127.0.0.1".into(),
        port: 0,
        ws_port,
        max_players: 4,
        rules: Rules { max_players_per_address: 1, afk_kick, ..Rules::default() },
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
    let url = start(0.0).await;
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

/// The next message for this player that isn't about the heartbeat, within `seconds`.
async fn next(ws: &mut Ws, seconds: f64) -> Option<(u8, Data)> {
    let wait = tokio::time::sleep(Duration::from_secs_f64(seconds));
    tokio::pin!(wait);
    loop {
        tokio::select! {
            () = &mut wait => return None,
            m = ws.next() => match m {
                Some(Ok(Message::Binary(b))) => {
                    let (t, seq, data) = decode(unframe(&b).unwrap()).unwrap();
                    if let Some(seq) = seq {
                        ws.send(Message::Binary(encode(msg::ACK, &Data::new().with("seq", seq), None).unwrap().into())).await.unwrap();
                    }
                    if matches!(t, msg::CHAT | msg::JOIN_REJECT) {
                        return Some((t, data));
                    }
                }
                Some(Ok(_)) => {}
                _ => return None,
            }
        }
    }
}

#[tokio::test]
async fn absent_players_make_room() {
    let url = start(3.0).await;
    let state = |seq: i64, state: i64| {
        Message::Binary(encode(msg::PLAYER_STATE, &Data::new().with("state", state), Some(seq as u16)).unwrap().into())
    };
    let (mut away, mut loading) = (connect(&url).await, connect(&url).await);
    away.send(join(1)).await.unwrap();
    loading.send(join(2)).await.unwrap();
    loading.send(state(0, 1)).await.unwrap();

    // asked after half the time; input counts, and the time starts anew
    let (t, data) = next(&mut away, 2.5).await.expect("asked");
    assert!(t == msg::CHAT && data.str("text").contains("Are you still there?"), "{data:?}");
    away.send(state(0, 2)).await.unwrap();
    let asked = std::time::Instant::now();
    let (t, data) = next(&mut away, 2.5).await.expect("asked again");
    assert!(t == msg::CHAT && data.str("text").contains("Are you still there?"), "{data:?}");
    let (t, data) = next(&mut away, 2.5).await.expect("removed");
    assert!(t == msg::JOIN_REJECT && data.str("reason").contains("You did nothing for"), "{data:?}");
    assert!((2.8..4.0).contains(&asked.elapsed().as_secs_f64()), "after {:?}", asked.elapsed());

    assert!(next(&mut loading, 0.5).await.is_none(), "who loads the map isn't absent");
    away = connect(&url).await;
    away.send(join(3)).await.unwrap();
    away.send(info()).await.unwrap();
    let players = loop {
        if let Message::Text(t) = away.next().await.unwrap().unwrap() {
            break t.to_string();
        }
    };
    assert!(players.contains("\"players\":2"), "may join again: {players}");
}
