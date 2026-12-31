//! A game whose broadcast doesn't reach the relay: the relay calls the address it is given.

use std::time::Duration;

use futures_util::StreamExt;
use mp_proto::{decode, encode, msg, unframe, Data};
use mp_relay::{run, RelayConfig, RelayEvent};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

#[tokio::test]
async fn calls_a_game() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = server.local_addr().unwrap().to_string();
    let (got_tx, mut got) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let (stream, _) = server.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        while let Some(Ok(m)) = ws.next().await {
            if m.is_binary() {
                let _ = got_tx.send(m.into_data().to_vec());
            }
        }
    });

    let (events_tx, mut events) = mpsc::unbounded_channel();
    let (calls, calls_rx) = mpsc::unbounded_channel();
    let (_stop, stopped) = watch::channel(false);
    let cfg = RelayConfig { server: url, port: 0, bind: "0.0.0.0".into(), local_only: true, password: None, mods: None };
    tokio::spawn(run(cfg, events_tx, Some(calls_rx), stopped));
    assert!(matches!(events.recv().await, Some(RelayEvent::Listening(_))));

    let game = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    calls.send(game.local_addr().unwrap()).unwrap();
    drop(calls); // the relay goes on without its caller
    let mut buf = [0u8; 256];
    let (n, relay) = timeout(Duration::from_secs(5), game.recv_from(&mut buf)).await.expect("no call").unwrap();
    let (t, _, _) = decode(unframe(&buf[..n]).unwrap()).unwrap();
    assert_eq!(t, msg::DISCOVER);

    let search = encode(msg::DISCOVER, &Data::new().with("nonce", 7).with("version", 1), None).unwrap();
    game.send_to(&search, relay).await.unwrap();
    assert_eq!(timeout(Duration::from_secs(5), got.recv()).await.unwrap(), Some(search), "the server gets the game's search");
}
