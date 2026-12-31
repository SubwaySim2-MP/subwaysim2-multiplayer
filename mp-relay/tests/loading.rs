//! A game that loads the map sends nothing for a while: its connection must stay open.

use std::time::Duration;

use futures_util::StreamExt;
use mp_proto::msg;
use mp_relay::{run, RelayConfig, RelayEvent};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{mpsc, watch};

#[tokio::test]
#[ignore = "takes 40 s"]
async fn connection_stays_open_while_the_map_loads() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = server.local_addr().unwrap().to_string();
    let (got_tx, mut got) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        for connection in 1.. {
            let (stream, _) = server.accept().await.unwrap();
            let got_tx = got_tx.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(m)) = ws.next().await {
                    if m.is_binary() {
                        let _ = got_tx.send(connection);
                    }
                }
            });
        }
    });

    let (events_tx, mut events) = mpsc::unbounded_channel();
    let (_stop, stopped) = watch::channel(false);
    let cfg = RelayConfig { server: url, port: 0, bind: "127.0.0.1".into(), local_only: true, password: None, mods: None };
    tokio::spawn(run(cfg, events_tx, None, stopped));
    let Some(RelayEvent::Listening(relay)) = events.recv().await else { panic!("relay not up") };

    let game = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ping = mp_proto::encode(msg::PING, &mp_proto::Data::new().with("seq", 1).with("clientTime", 1).with("rtt", 0), None).unwrap();
    game.send_to(&ping, relay).await.unwrap();
    assert_eq!(got.recv().await, Some(1));
    tokio::time::sleep(Duration::from_secs(38)).await;
    game.send_to(&ping, relay).await.unwrap();
    assert_eq!(got.recv().await, Some(1), "the game came back over another connection");
}
