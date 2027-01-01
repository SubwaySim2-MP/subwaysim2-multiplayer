//! MP launcher of SWS2_Multiplayer, started instead of the game.
//!
//! Without arguments: the window (server list, name, Play). Play checks that the
//! mod's pak is in the game's Mods folder, starts the relay (UDP 47830 <-> the server's
//! WebSocket), writes MP_Launch.lua and starts the game through Steam; the game joins
//! from its main menu. The window also offers to update the launcher and the pak from the
//! GitHub releases (update.rs).
//!
//! For scripts and tests, without a window:
//!   mp-launcher info <address>           server info as JSON, ping, URL
//!   mp-launcher scan                     servers on the LAN
//!   mp-launcher play <address> --name N [--password PW] [--no-game] [--relay-port P]
//!   mp-launcher mods [--out FILE]        for hosts: the checksums of the installed mods
//!   mp-launcher update [--check]         install what the latest release has (--check: only say)
//! MP_GAME_DIR overrides the game folder (Documents/My Games/SubwaySim 2).

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod core;
mod discord;
mod games;
mod lang;
mod mods;
#[cfg(any(target_os = "linux", test))]
mod proton;
mod signature;
mod update;

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use tokio::sync::{mpsc, watch};

#[derive(Parser)]
#[command(version, about = "SWS2_Multiplayer launcher")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// print a server's info as JSON
    Info { address: String },
    /// list the servers on the LAN
    Scan,
    /// update the launcher and the mod from the latest GitHub release
    Update {
        /// only say what there is
        #[arg(long)]
        check: bool,
    },
    /// for hosts: write MP_Mods.toml, the checksums of the mods in the game's Mods folder
    Mods {
        /// (default: MP_Mods.toml in Documents/My Games/SubwaySim 2, where the map exports are)
        #[arg(long, value_name = "FILE")]
        out: Option<std::path::PathBuf>,
    },
    /// play on a server without the window (Ctrl+C or closing stdin stops)
    Play {
        address: String,
        #[arg(long)]
        name: String,
        /// do not start the game
        #[arg(long)]
        no_game: bool,
        #[arg(long, default_value_t = core::RELAY_PORT)]
        relay_port: u16,
        /// the server's password (or the environment variable MP_PASSWORD)
        #[arg(long, env = "MP_PASSWORD", hide_env_values = true)]
        password: Option<String>,
    },
}

fn out(text: impl AsRef<str>) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{}", text.as_ref());
    let _ = o.flush();
}

async fn headless(cmd: Command) -> Result<(), String> {
    match cmd {
        Command::Info { address } => {
            let found = core::find_server(&address).await?;
            out(found.raw.to_string());
            out(format!("{} ms", found.ping));
            out(found.url);
        }
        Command::Scan => {
            for s in core::scan_lan(Duration::from_millis(1500)).await? {
                out(format!("{}  {}  map {}  {}/{}  protocol {}", s.addr, s.name, s.map, s.players, s.max_players, s.protocol));
            }
        }
        Command::Update { check } => {
            let game_dir = core::game_dir().ok_or_else(core::no_game_dir)?;
            tokio::task::spawn_blocking(move || {
                let found = update::check(&game_dir)?;
                if found.is_empty() {
                    out("up to date");
                } else {
                    out(format!("{} available: {}", found.version, found.what()));
                    if !check {
                        update::install(&found, &game_dir)?;
                        out("installed");
                    }
                }
                Ok::<_, String>(())
            })
            .await
            .map_err(|e| e.to_string())??;
        }
        Command::Mods { out: file } => {
            let game_dir = core::game_dir().ok_or_else(core::no_game_dir)?;
            let (text, remarks) = mods::checksum_file(&game_dir.join("Mods"))?;
            let file = file.unwrap_or_else(|| game_dir.join(mods::FILE_NAME));
            std::fs::write(&file, text).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
            remarks.iter().for_each(out);
            out(format!("Wrote {}", file.display()));
        }
        Command::Play { address, name, no_game, relay_port, password } => {
            let game_dir = core::game_dir().ok_or_else(core::no_game_dir)?;
            let opts = core::PlayOptions {
                address,
                name,
                relay_port,
                start_game: !no_game,
                game_dir,
                password,
            };
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (stop_tx, stop_rx) = watch::channel(false);
            tokio::spawn(async move {
                while let Some(r) = rx.recv().await {
                    match r {
                        core::Report::Step(s) => out(format!("[step] {s}")),
                        core::Report::Log(l) => out(l),
                        core::Report::Ready { .. } => out("[ready]"),
                        core::Report::Relay(ev) => out(format!("[relay] {ev}")),
                    }
                }
            });
            // stop on Ctrl+C or when stdin closes (the test harness ends it that way)
            let stop_c = stop_tx.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                let _ = stop_c.send(true);
            });
            std::thread::spawn(move || {
                let mut line = String::new();
                while std::io::stdin().read_line(&mut line).is_ok_and(|n| n > 0) {
                    if line.trim() == "stop" {
                        break;
                    }
                    line.clear();
                }
                let _ = stop_tx.send(true);
            });
            core::play(opts, tx, stop_rx).await?;
            out("[stopped]");
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(cmd) = args.command {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
        return match rt.block_on(headless(cmd)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                out(format!("error: {e}"));
                ExitCode::FAILURE
            }
        };
    }
    lang::follow_system();
    update::clean_up();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icon.png")).expect("icon.png is a PNG");
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("SubwaySim 2 Multiplayer")
            .with_icon(icon)
            .with_inner_size([760.0, 460.0])
            .with_min_inner_size([560.0, 320.0]),
        ..Default::default()
    };
    match eframe::run_native("SubwaySim 2 Multiplayer", options, Box::new(|cc| {
        app::add_icon_font(&cc.egui_ctx);
        Ok(Box::new(app::Launcher::new(cc)))
    })) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            out(format!("error: {e}"));
            ExitCode::FAILURE
        }
    }
}
