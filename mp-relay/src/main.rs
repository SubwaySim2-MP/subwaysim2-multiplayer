//! Relay on the player's PC: the game's UDP traffic <-> a server anywhere over WebSocket
//! (see lib.rs). The launcher has the same relay built in; this is the command line form.
//!
//!   mp-relay --server ws://my-vps.example.org:47820
//!
//! A server on the same PC also needs UDP port 47820: run the relay on another PC, or the
//! server with --port <other>.

use std::io::Write as _;
use std::process::ExitCode;

use clap::Parser;
use mp_relay::{run, RelayConfig};
use tokio::sync::{mpsc, watch};

#[derive(Parser)]
#[command(version, about = "Relay: the game's UDP port <-> a SWS2_Multiplayer server over WebSocket")]
struct Args {
    /// the server's WebSocket address, e.g. ws://my-vps.example.org:47820 (wss:// for TLS)
    #[arg(long)]
    server: String,
    /// UDP port the game searches for servers on
    #[arg(long, default_value_t = 47820)]
    port: u16,
    #[arg(long, default_value = "0.0.0.0")]
    bind: String,
    /// relay only the game on this PC, not other PCs on the LAN
    #[arg(long)]
    local_only: bool,
    /// the server's password (or the environment variable MP_PASSWORD)
    #[arg(long, env = "MP_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// the game's Mods folder on this PC, for servers that check mods
    /// (Documents/My Games/SubwaySim 2/Mods)
    #[arg(long, value_name = "FOLDER")]
    mods_dir: Option<std::path::PathBuf>,
}

fn log(text: impl AsRef<str>) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", text.as_ref());
    let _ = out.flush();
}

async fn main_async(args: Args) -> Result<(), String> {
    let mods = match &args.mods_dir {
        Some(dir) => {
            log(format!("Reading the mods in {}...", dir.display()));
            let paks = mp_proto::mods::paks(dir);
            let names = paks.iter().map(|(name, _)| name.as_str());
            Some(mp_proto::mods::installed(dir, names, mp_proto::mods::checksum)?)
        }
        None => None,
    };
    let cfg = RelayConfig {
        server: args.server,
        port: args.port,
        bind: args.bind,
        local_only: args.local_only,
        password: args.password.filter(|p| !p.is_empty()),
        mods,
    };
    log(format!("Relay to {}", mp_relay::server_url(&cfg.server)));
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<mp_relay::RelayEvent>();
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            log(ev.to_string());
            if matches!(ev, mp_relay::RelayEvent::Listening(_)) {
                log("In the game: Ctrl+Shift+J in the main menu finds the relay. This needs the mod's developer mode:");
                log(r"  Documents\My Games\SubwaySim 2\MP_Dev.lua containing: return { debugKeys = true };");
            }
        }
    });
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(true);
    });
    run(cfg, ev_tx, None, stop_rx).await?;
    log("Relay stopped.");
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    match rt.block_on(main_async(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log(e);
            ExitCode::FAILURE
        }
    }
}
