//! What the launcher does, without its window: ask servers, find LAN servers, install the
//! server's mod, run the relay, tell the game to join and start it.
//!
//! The game side (`Lua/MP_Session.lua`): in the main menu the mod reads
//! `My Games/SubwaySim 2/MP_Launch.lua` every 2 s. With `mode = "join"` and a launch id it
//! has not joined yet, it broadcasts DISCOVER to the launch file's port: the launcher's
//! relay, which only answers this PC's game (LAN servers are on 47820, so they don't
//! answer). Everything else is the normal join through the relay.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use mp_proto::modfiles::{self, ModFiles, MOD_NAME};
use mp_proto::{decode, encode, msg, unframe, Data, PROTOCOL_VERSION};
use mp_relay::{RelayConfig, RelayEvent};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

/// UDP port of the launcher's relay (the game broadcasts there; LAN servers use 47820)
pub const RELAY_PORT: u16 = 47830;
pub const SERVER_PORT: u16 = 47820;
pub const STEAM_APP_ID: u32 = 2707070;
pub const GAME_PROCESSES: &[&str] = &["SubwaySim2-Win64-Shipping.exe", "SubwaySim2.exe"];
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const MOD_TIMEOUT: Duration = Duration::from_secs(30);

/// `Documents/My Games/SubwaySim 2` (MP_GAME_DIR overrides it, for tests).
pub fn game_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("MP_GAME_DIR") {
        return Some(PathBuf::from(d));
    }
    Some(dirs::document_dir()?.join("My Games").join("SubwaySim 2"))
}

pub fn mod_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("Mods").join(MOD_NAME)
}

/// Is `file` a pak of the mod `name`? For ours: `SWS2_Multiplayer.pak`, `SWS2_Multiplayer_v1.pak`,
/// `SWS2_Multiplayer-Windows.pak`; not `SWS2_MultiplayerServerExport_v1.pak` (another mod)
/// and not `SWS2_Multiplayer_v1.pak.disabled`.
fn is_pak_of(name: &str, file: &str) -> bool {
    let Some(rest) = file.strip_prefix(name) else { return false };
    let Some(rest) = rest.strip_suffix(".pak").or_else(|| rest.strip_suffix(".PAK")) else { return false };
    rest.is_empty() || rest.starts_with('_') || rest.starts_with('-')
}

/// Is the mod `name` in `My Games/SubwaySim 2/Mods`, as a pak or a folder?
pub fn has_mod(game_dir: &Path, name: &str) -> bool {
    let mods = game_dir.join("Mods");
    mods.join(name).join("mod.lua").is_file()
        || std::fs::read_dir(mods).is_ok_and(|entries| {
            entries.filter_map(Result::ok).any(|e| e.path().is_file() && is_pak_of(name, &e.file_name().to_string_lossy()))
        })
}

/// The mod's release pak in `My Games/SubwaySim 2/Mods`, where the game loads mod paks from.
pub fn installed_pak(game_dir: &Path) -> Option<PathBuf> {
    let mut paks: Vec<PathBuf> = std::fs::read_dir(game_dir.join("Mods"))
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter(|e| is_pak_of(MOD_NAME, &e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    paks.sort();
    paks.pop()
}

/// `host`, `host:port`, `ws://host:port/...` -> a WebSocket URL (ws: default port 47820).
pub fn server_url(address: &str) -> String {
    let address = address.trim();
    let (scheme, rest) = match address.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => ("ws".to_string(), address),
    };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let has_port = if host.starts_with('[') { host.contains("]:") } else { host.contains(':') };
    if has_port || scheme != "ws" {
        format!("{scheme}://{host}{path}") // wss: a reverse proxy, port 443
    } else {
        format!("{scheme}://{host}:{SERVER_PORT}{path}")
    }
}

/// A server's answer to `{"type": "info"}` (see mp-server/src/server.rs).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ServerInfo {
    pub name: String,
    pub map: String,
    pub protocol: u32,
    #[serde(rename = "mod")]
    pub mod_version: String,
    pub players: usize,
    pub max_players: usize,
    pub player_names: Vec<String>,
    pub world_time: Option<String>,
    pub weather: Option<String>,
    pub timescale: Option<f64>,
    pub trains: Option<usize>,
    pub free_trains: Option<usize>,
    pub driven_trains: Option<usize>,
    /// players must log in (mp_proto::auth)
    pub password: bool,
    /// the mod the server's map is from (None: a map of the game)
    pub map_mod: Option<String>,
}

/// One JSON request over a fresh WebSocket connection. Returns the answer and the time
/// from sending the request to the answer.
pub async fn request(url: &str, req: Value, timeout: Duration) -> Result<(Value, Duration), String> {
    request_as(url, req, timeout, None).await
}

/// `request`, logged in with `password` first (servers with a password).
pub async fn request_as(url: &str, req: Value, timeout: Duration, password: Option<&str>) -> Result<(Value, Duration), String> {
    let (mut ws, _) = tokio::time::timeout(QUERY_TIMEOUT, tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| "no answer".to_string())?
        .map_err(|e| short_error(&e.to_string()))?;
    if let Some(pw) = password {
        mp_relay::login(&mut ws, pw).await.map_err(|e| format!("login: {e}"))?;
    }
    let sent = Instant::now();
    ws.send(Message::Text(req.to_string().into())).await.map_err(|e| e.to_string())?;
    let answer = tokio::time::timeout(timeout, async {
        while let Some(m) = ws.next().await {
            match m {
                Ok(Message::Text(t)) => return serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()),
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("connection closed".to_string())
    })
    .await
    .map_err(|_| "no answer".to_string())??;
    let elapsed = sent.elapsed();
    let _ = ws.close(None).await;
    if answer.get("type").and_then(Value::as_str) == Some("error") {
        return Err(format!("server: {}", answer.get("error").and_then(Value::as_str).unwrap_or("error")));
    }
    Ok((answer, elapsed))
}

fn short_error(e: &str) -> String {
    if e.contains("refused") || e.contains("10061") {
        "connection refused (server down or WebSocket port closed)".into()
    } else {
        e.to_string()
    }
}

/// Server info and the round trip time in ms.
pub async fn query_info(url: &str) -> Result<(ServerInfo, u64), String> {
    let (v, rtt) = request(url, json!({"type": "info"}), QUERY_TIMEOUT).await?;
    let info: ServerInfo = serde_json::from_value(v).map_err(|e| e.to_string())?;
    Ok((info, rtt.as_millis() as u64))
}

/// Log in once to check the password (wrong ones are counted: the server locks out an
/// address after a few for a minute).
pub async fn check_login(url: &str, password: &str) -> Result<(), String> {
    let (mut ws, _) = tokio::time::timeout(QUERY_TIMEOUT, tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| "no answer".to_string())?
        .map_err(|e| short_error(&e.to_string()))?;
    let r = mp_relay::login(&mut ws, password).await;
    let _ = ws.close(None).await;
    r
}

/// The mod's files of a server: (version, files).
pub async fn fetch_mod(url: &str, password: Option<&str>) -> Result<(String, ModFiles), String> {
    let (v, _) = request_as(url, json!({"type": "mod"}), MOD_TIMEOUT, password).await?;
    let files: ModFiles = serde_json::from_value(v.get("files").cloned().unwrap_or(Value::Null)).unwrap_or_default();
    let version = v.get("version").and_then(Value::as_str).unwrap_or("").to_string();
    if !files.is_empty() && modfiles::version(&files) != version {
        return Err("the mod files arrived damaged".into());
    }
    Ok((version, files))
}

/// A server that answered the LAN search (UDP broadcast, as the game does it).
#[derive(Debug, Clone)]
pub struct LanServer {
    pub addr: SocketAddr,
    pub name: String,
    pub map: String,
    pub players: i64,
    pub max_players: i64,
    pub protocol: i64,
}

pub async fn scan_lan(duration: Duration) -> Result<Vec<LanServer>, String> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.map_err(|e| e.to_string())?;
    sock.set_broadcast(true).map_err(|e| e.to_string())?;
    let nonce = (SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(1) & 0x7FFF_FFFF) as i64;
    let datagram = encode(msg::DISCOVER, &Data::new().with("nonce", nonce).with("version", PROTOCOL_VERSION), None)
        .map_err(|e| e.to_string())?;
    let mut found: Vec<LanServer> = Vec::new();
    let end = Instant::now() + duration;
    let mut next_send = Instant::now();
    let mut buf = vec![0u8; 2048];
    while Instant::now() < end {
        if Instant::now() >= next_send {
            let _ = sock.send_to(&datagram, ("255.255.255.255", SERVER_PORT)).await;
            next_send = Instant::now() + Duration::from_millis(500);
        }
        let wait = next_send.min(end).saturating_duration_since(Instant::now());
        if let Ok(Ok((n, from))) = tokio::time::timeout(wait, sock.recv_from(&mut buf)).await {
            let Ok((t, _, d)) = unframe(&buf[..n]).and_then(decode) else { continue };
            if t == msg::SERVER_INFO && d.int("nonce") == nonce && !found.iter().any(|s| s.addr == from) {
                found.push(LanServer {
                    addr: from,
                    name: d.str("serverName").to_string(),
                    map: d.str("mapName").to_string(),
                    players: d.int("players"),
                    max_players: d.int("maxPlayers"),
                    protocol: d.int("version"),
                });
            }
        }
    }
    Ok(found)
}

// -- launch file -----------------------------------------------------------------------------

fn lua_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if (c as u32) < 32 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn new_launch_id() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{:x}{:08x}", t.as_secs(), t.subsec_nanos())
}

/// `MP_Launch.lua`: the game joins through the relay on `port`, as `name`. `time` (Unix
/// seconds) lets the mod ignore a request a crashed launcher left behind: it only wakes up
/// for requests a few minutes old (MP_Gate.lua).
pub fn write_launch(game_dir: &Path, id: &str, port: u16, name: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(game_dir)?;
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    std::fs::write(
        game_dir.join("MP_Launch.lua"),
        format!(
            "return {{ mode = \"join\", id = {}, port = {port}, name = {}, time = {time} }};\n",
            lua_quote(id),
            lua_quote(name)
        ),
    )
}

/// The launcher is gone: the game must not join on its own any more.
pub fn clear_launch(game_dir: &Path) -> std::io::Result<()> {
    let path = game_dir.join("MP_Launch.lua");
    if path.exists() {
        std::fs::write(path, "return { mode = \"none\" };\n")?;
    }
    Ok(())
}

// -- the game --------------------------------------------------------------------------------

#[cfg(windows)]
fn hidden(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}

pub fn game_running() -> bool {
    #[cfg(windows)]
    {
        let out = hidden(&mut std::process::Command::new("tasklist")).args(["/NH", "/FO", "CSV"]).output();
        if let Ok(out) = out {
            let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            return GAME_PROCESSES.iter().any(|p| text.contains(&format!("\"{}\"", p.to_ascii_lowercase())));
        }
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Start the game through Steam.
pub fn start_game() -> Result<(), String> {
    let url = format!("steam://rungameid/{STEAM_APP_ID}");
    #[cfg(windows)]
    let r = hidden(&mut std::process::Command::new("cmd")).args(["/C", "start", "", &url]).spawn();
    #[cfg(not(windows))]
    let r = std::process::Command::new("xdg-open").arg(&url).spawn();
    r.map(|_| ()).map_err(|e| format!("could not start Steam: {e}"))
}

// -- Play ------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct PlayOptions {
    pub url: String,
    pub name: String,
    pub relay_port: u16,
    pub start_game: bool,
    pub game_dir: PathBuf,
    /// for servers with a password
    pub password: Option<String>,
}

/// What the Play flow reports.
#[derive(Debug, Clone)]
pub enum Report {
    /// the current step, for the status line
    Step(String),
    Log(String),
    /// the relay runs and the launch file is written: the game may join
    Ready,
    Relay(RelayEvent),
}

/// Ask the server, install its mod, start the relay, write the launch file, start the
/// game; then relay until `stop` turns true. The launch file is cleared at the end.
pub async fn play(opts: PlayOptions, report: mpsc::UnboundedSender<Report>, stop: watch::Receiver<bool>) -> Result<(), String> {
    let say = |r: Report| {
        let _ = report.send(r);
    };
    say(Report::Step("Asking the server".into()));
    let (info, rtt) = query_info(&opts.url).await.map_err(|e| format!("{}: {e}", opts.url))?;
    say(Report::Log(format!(
        "{}: map {}, {}/{} players, {} ms",
        info.name, info.map, info.players, info.max_players, rtt
    )));
    if info.players >= info.max_players && info.max_players > 0 {
        return Err("the server is full".into());
    }
    let password = if info.password {
        let Some(pw) = opts.password.as_deref().filter(|p| !p.is_empty()) else {
            return Err("this server needs a password".into());
        };
        say(Report::Step("Logging in".into()));
        check_login(&opts.url, pw).await?;
        say(Report::Log("Password accepted.".into()));
        Some(pw.to_string())
    } else {
        None
    };

    say(Report::Step("Checking the mod".into()));
    let dir = mod_dir(&opts.game_dir);
    let installed = modfiles::read_dir(&dir).map_err(|e| format!("reading {}: {e}", dir.display()))?;
    if info.mod_version.is_empty() {
        // the normal case for a release: the player installed the mod's pak
        let pak = installed_pak(&opts.game_dir);
        let loose = installed.contains_key("mod.lua");
        match (&pak, loose) {
            (None, false) => {
                return Err(format!(
                    "the mod is not installed: copy {MOD_NAME}_v1.pak into {}",
                    opts.game_dir.join("Mods").display()
                ))
            }
            (Some(p), false) => say(Report::Log(format!("Using the installed mod {}.", p.display()))),
            (None, true) => say(Report::Log(format!("Using the mod's Lua files in {}.", dir.display()))),
            (Some(p), true) => say(Report::Log(format!(
                "Warning: the Lua files in {} replace the scripts of {}. Delete that folder to use the pak alone.",
                dir.display(),
                p.display()
            ))),
        }
    } else if modfiles::version(&installed) == info.mod_version {
        say(Report::Log(format!("Mod up to date ({}).", info.mod_version)));
    } else {
        say(Report::Step("Installing the server's mod".into()));
        let (version, files) = fetch_mod(&opts.url, password.as_deref()).await?;
        let changed = modfiles::install(&dir, &files).map_err(|e| format!("installing the mod into {}: {e}", dir.display()))?;
        say(Report::Log(format!("Mod {version} installed: {changed} files changed in {}.", dir.display())));
        if game_running() {
            say(Report::Log("The game is already running with the old mod: restart it to load the new one.".into()));
        }
    }

    // only a hint: the pak may have another name. The game and the server check the mod itself.
    if let Some(name) = info.map_mod.as_deref().filter(|n| !n.is_empty() && !has_mod(&opts.game_dir, n)) {
        say(Report::Log(format!(
            "Warning: this server's map needs the mod {name}, and there is no {name}_v1.pak in {}.",
            opts.game_dir.join("Mods").display()
        )));
    }

    say(Report::Step("Starting the relay".into()));
    let cfg = RelayConfig {
        server: opts.url.clone(),
        port: opts.relay_port,
        bind: "0.0.0.0".into(),
        local_only: true,
        password,
    };
    let (relay_tx, mut relay_rx) = mpsc::unbounded_channel::<RelayEvent>();
    let mut relay = tokio::spawn(mp_relay::run(cfg, relay_tx, stop.clone()));
    // up when it listens; an error ends the task first
    tokio::select! {
        ev = relay_rx.recv() => {
            if let Some(ev) = ev {
                say(Report::Relay(ev));
            }
        }
        r = &mut relay => {
            return Err(match r {
                Ok(Err(e)) => e,
                Ok(Ok(())) => "the relay stopped".into(),
                Err(e) => e.to_string(),
            });
        }
    }

    let id = new_launch_id();
    write_launch(&opts.game_dir, &id, opts.relay_port, &opts.name)
        .map_err(|e| format!("writing MP_Launch.lua in {}: {e}", opts.game_dir.display()))?;
    if opts.start_game {
        if game_running() {
            say(Report::Log("The game is running: it joins from the main menu.".into()));
        } else {
            start_game()?;
            say(Report::Log("Starting SubwaySim 2 through Steam...".into()));
        }
    }
    say(Report::Ready);
    say(Report::Step("Waiting for the game".into()));

    let result = loop {
        tokio::select! {
            ev = relay_rx.recv() => match ev {
                Some(ev) => say(Report::Relay(ev)),
                None => break Ok(()),
            },
            r = &mut relay => break match r {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            },
        }
    };
    let _ = clear_launch(&opts.game_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(server_url("example.org"), "ws://example.org:47820");
        assert_eq!(server_url(" 10.0.0.2:5000 "), "ws://10.0.0.2:5000");
        assert_eq!(server_url("wss://example.org/mp"), "wss://example.org/mp");
        assert_eq!(server_url("ws://[::1]:9"), "ws://[::1]:9");
        assert_eq!(lua_quote("a\"b\\c\nd"), "\"a\\\"b\\\\c d\"");
    }

    #[test]
    fn mod_paks() {
        assert!(is_pak_of(MOD_NAME, "SWS2_Multiplayer_v1.pak"));
        assert!(is_pak_of(MOD_NAME, "SWS2_Multiplayer.pak"));
        assert!(is_pak_of(MOD_NAME, "SWS2_Multiplayer-Windows.pak"));
        assert!(!is_pak_of(MOD_NAME, "SWS2_MultiplayerServerExport_v1.pak"));
        assert!(!is_pak_of(MOD_NAME, "SWS2_Multiplayer_v1.pak.disabled"));
        assert!(!is_pak_of(MOD_NAME, "SWS2_Multiplayer"));

        let game = std::env::temp_dir().join(format!("mp_launcher_paks_{}", std::process::id()));
        let mods = game.join("Mods");
        std::fs::create_dir_all(mods.join(MOD_NAME)).unwrap(); // a loose folder is no pak
        assert_eq!(installed_pak(&game), None);
        for f in ["SWS2_MultiplayerServerExport_v1.pak", "SWS2_Multiplayer_v1.pak.disabled", "Other_v1.pak"] {
            std::fs::write(mods.join(f), b"").unwrap();
        }
        assert_eq!(installed_pak(&game), None);
        std::fs::write(mods.join("SWS2_Multiplayer_v1.pak"), b"").unwrap();
        assert_eq!(installed_pak(&game), Some(mods.join("SWS2_Multiplayer_v1.pak")));

        // the mod of a server's map: a pak, or a folder with its mod.lua
        assert!(has_mod(&game, "Other") && !has_mod(&game, "Oth") && !has_mod(&game, "Loose"));
        std::fs::create_dir_all(mods.join("Loose")).unwrap();
        assert!(!has_mod(&game, "Loose"), "an empty folder is no mod");
        std::fs::write(mods.join("Loose").join("mod.lua"), b"").unwrap();
        assert!(has_mod(&game, "Loose"));
        assert!(!has_mod(&game.join("nowhere"), "Other"));
        let _ = std::fs::remove_dir_all(&game);
    }
}
