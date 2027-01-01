//! What the launcher does, without its window: ask servers, find LAN servers, check that the
//! mod is installed, run the relay, tell the game to join and start it.
//!
//! The game side (`Lua/MP_Session.lua`): in the main menu the mod reads
//! `My Games/SubwaySim 2/MP_Launch.lua` every 2 s. With `mode = "join"` and a launch id it
//! has not joined yet, it broadcasts DISCOVER to the launch file's port: the launcher's
//! relay, which only answers this PC's game (LAN servers are on 47820, so they don't
//! answer). If the broadcast doesn't get there, the launcher has its relay call the game (games.rs).
//! Everything else is the normal join through the relay.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{stream::FuturesUnordered, SinkExt, StreamExt};
use mp_proto::{decode, encode, msg, unframe, Data, PROTOCOL_VERSION};
use mp_relay::{RelayConfig, RelayEvent};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::games;
use crate::lang::{german, tr};
use crate::mods;

/// UDP port of the launcher's relay (the game broadcasts there; LAN servers use 47820)
pub const RELAY_PORT: u16 = 47830;
pub const SERVER_PORT: u16 = 47820;
/// The mod's name: its pak's, and that of its folder in `My Games/SubwaySim 2/Mods`.
pub const MOD_NAME: &str = "SWS2_Multiplayer";
pub const STEAM_APP_ID: u32 = 2707070;
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
/// How much longer than an open connection an encrypted one may take to be preferred: a firewall
/// that swallows port 443 must not hold up the list until QUERY_TIMEOUT.
const BETTER_GRACE: Duration = Duration::from_millis(1500);
/// for a look whether the other scheme would have worked
const HINT_TIMEOUT: Duration = Duration::from_secs(3);

/// `Documents/My Games/SubwaySim 2`, on Linux the one in the game's Proton prefix
/// (MP_GAME_DIR overrides it).
pub fn game_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("MP_GAME_DIR") {
        return Some(PathBuf::from(d));
    }
    #[cfg(target_os = "linux")]
    return crate::proton::game_dir(&dirs::home_dir()?);
    #[cfg(not(target_os = "linux"))]
    Some(dirs::document_dir()?.join("My Games").join("SubwaySim 2"))
}

/// Why there is no `game_dir`.
pub fn no_game_dir() -> &'static str {
    if cfg!(target_os = "linux") {
        tr(
            "SubwaySim 2 was not found in Steam: start it once with Proton, then start the launcher again",
            "SubwaySim 2 wurde in Steam nicht gefunden: starte es einmal mit Proton und dann den Launcher neu",
        )
    } else {
        tr("the Documents folder was not found", "der Ordner Dokumente wurde nicht gefunden")
    }
}

pub fn mod_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("Mods").join(MOD_NAME)
}

/// Is the mod `name` in `My Games/SubwaySim 2/Mods`, as a pak or a folder?
pub fn has_mod(game_dir: &Path, name: &str) -> bool {
    if !mp_proto::mods::is_mod_name(name) {
        return false;
    }
    let dir = game_dir.join("Mods");
    mp_proto::mods::is_loose(&dir, name) || mp_proto::mods::paks(&dir).iter().any(|(n, _)| n == name)
}

/// The mod's release pak in `My Games/SubwaySim 2/Mods`, where the game loads mod paks from.
pub fn installed_pak(game_dir: &Path) -> Option<PathBuf> {
    mp_proto::mods::paks(&game_dir.join("Mods")).into_iter().find(|(name, _)| name == MOD_NAME).map(|(_, path)| path)
}

/// Is this our pak with the number of a repeated download, which the game doesn't load:
/// `SWS2_Multiplayer_v1 (1).pak`, or `..._v1(1).pak` from Firefox?
fn is_numbered_pak(file: &str) -> bool {
    let Some(mut name) = file.strip_suffix(".pak") else { return false };
    let mut numbered = false;
    while let Some((rest, number)) = name.strip_suffix(')').and_then(|n| n.rsplit_once('(')) {
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        name = rest.trim_end_matches(' ');
        numbered = true;
    }
    numbered && mp_proto::mods::mod_of_pak(&format!("{name}.pak")) == Some(MOD_NAME)
}

/// Our paks with a download's number in the name, the newest first.
fn numbered_paks(game_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(game_dir.join("Mods")) else { return vec![] };
    let mut found: Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file() && is_numbered_pak(&e.file_name().to_string_lossy()))
        .map(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.path()))
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, path)| path).collect()
}

/// Without a pak the game loads, give the newest numbered one its right name. Returns its old path.
fn repair_pak_name(game_dir: &Path) -> Result<Option<PathBuf>, String> {
    let right = game_dir.join("Mods").join(format!("{MOD_NAME}_v1.pak"));
    // never over a file that is there
    if installed_pak(game_dir).is_some() || right.exists() {
        return Ok(None);
    }
    let Some(old) = numbered_paks(game_dir).into_iter().next() else { return Ok(None) };
    match std::fs::rename(&old, &right) {
        Ok(()) => Ok(Some(old)),
        Err(e) if german() => Err(format!("{} muss {MOD_NAME}_v1.pak heißen und lässt sich nicht umbenennen: {e}", old.display())),
        Err(e) => Err(format!("{} must be named {MOD_NAME}_v1.pak and cannot be renamed: {e}", old.display())),
    }
}

/// `host`, `host:port`, `ws://host:port/...` -> a WebSocket URL (ws: default port 47820).
/// The address of a live map (`http://`, `https://`) means its server. Without a scheme this
/// is only the first guess, and what the settings know the server by: see `find_server`.
pub fn server_url(address: &str) -> String {
    let (scheme, rest) = mp_relay::split_scheme(address);
    let scheme = scheme.unwrap_or_else(|| "ws".into());
    // a browser leaves out port 80, not 47820
    let port = if address.trim().to_ascii_lowercase().starts_with("http:") { 80 } else { SERVER_PORT };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let has_port = if host.starts_with('[') { host.contains("]:") } else { host.contains(':') };
    if has_port || scheme != "ws" {
        format!("{scheme}://{host}{path}") // wss: a reverse proxy, port 443
    } else {
        format!("{scheme}://{host}:{port}{path}")
    }
}

/// A server's answer to `{"type": "info"}` (see mp-server/src/server.rs).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ServerInfo {
    pub name: String,
    pub map: String,
    pub protocol: u32,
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
    /// the mods it checks (None or empty: it checks none, or is older than that)
    pub mods: Vec<mods::ServerMod>,
}

/// One JSON request over a fresh WebSocket connection. Returns the answer, the time from
/// sending the request to the answer, and the URL after redirects.
async fn request(url: &str, req: Value, timeout: Duration) -> Result<(Value, Duration, String), String> {
    let (mut ws, url) = mp_relay::connect_at(url, QUERY_TIMEOUT).await?;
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
        Err(tr("connection closed", "Verbindung geschlossen").to_string())
    })
    .await
    .map_err(|_| tr("no answer", "keine Antwort").to_string())??;
    let elapsed = sent.elapsed();
    let _ = ws.close(None).await;
    if answer.get("type").and_then(Value::as_str) == Some("error") {
        return Err(format!("server: {}", answer.get("error").and_then(Value::as_str).unwrap_or("error")));
    }
    Ok((answer, elapsed, url))
}

/// A server that has answered.
#[derive(Debug, Clone)]
pub struct Found {
    /// where (`ws://...` or `wss://...`), after redirects
    pub url: String,
    pub info: ServerInfo,
    /// the answer as it came
    pub raw: Value,
    /// round trip time in ms
    pub ping: u64,
}

/// Ask for the server info at a URL.
pub async fn query_info(url: &str) -> Result<Found, String> {
    ask(url, json!({"type": "info"})).await
}

/// The server info with a `"you"`: what the player with this key does (None without a key,
/// and from a server that is older than that).
pub async fn query_presence(url: &str, key: Option<&str>) -> Result<Found, String> {
    let mut request = json!({"type": "info"});
    if let Some(key) = key {
        request["key"] = key.into();
    }
    ask(url, request).await
}

/// The key the mod saves and sends to the servers it joins (MP_Session.playerKey); None
/// before the first join.
pub fn player_key(game_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(game_dir.join("MP_Key.lua")).ok()?;
    text.split('"').find(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())).map(String::from)
}

async fn ask(url: &str, req: Value) -> Result<Found, String> {
    let (raw, rtt, url) = request(url, req, QUERY_TIMEOUT).await?;
    if raw.get("type").and_then(Value::as_str) != Some("info") {
        return Err(tr("there is something at this address, but no multiplayer server", "unter dieser Adresse ist etwas, aber kein Multiplayer-Server").into());
    }
    let info: ServerInfo = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
    Ok(Found { url, info, raw, ping: rtt.as_millis() as u64 })
}

/// The server at an address as a player types it. Without a scheme all
/// `candidates` are tried, and encrypted wins. With one the launcher keeps to it, and only says so if the other one works:
/// who typed `wss://` must not end up on an open connection unasked.
pub async fn find_server(address: &str) -> Result<Found, String> {
    if mp_relay::split_scheme(address).0.is_none() {
        return first_of(&candidates(address)).await;
    }
    let url = server_url(address);
    let error = match query_info(&url).await {
        Ok(found) => return Ok(found),
        Err(e) => e,
    };
    if let Some(other) = other_scheme(address) {
        if let Ok(Ok(_)) = tokio::time::timeout(HINT_TIMEOUT, query_info(&other)).await {
            let open = if other.starts_with("ws:") { tr(", without encryption", ", ohne Verschlüsselung") } else { "" };
            return Err(if german() {
                format!("{error}. Unter {other} antwortet ein Server{open}: nimm diese Adresse")
            } else {
                format!("{error}. A server answers at {other}{open}: use this address")
            });
        }
    }
    Err(error)
}

/// The same address with the other scheme.
/// Without a port in the address it is the usual one of that scheme.
fn other_scheme(address: &str) -> Option<String> {
    let (scheme, rest) = mp_relay::split_scheme(address);
    match scheme.as_deref() {
        Some("ws") => Some(format!("wss://{rest}")),
        Some("wss") => Some(server_url(&format!("ws://{rest}"))),
        _ => None,
    }
}

/// Where a server may be whose address was typed without a scheme, the best first: encrypted,
/// the server's own port, and without a port in the address also a web server without TLS.
fn candidates(address: &str) -> Vec<String> {
    let rest = address.trim();
    let (secure, open, web) = (format!("wss://{rest}"), server_url(rest), server_url(&format!("http://{rest}")));
    if web == open { vec![secure, open] } else { vec![secure, open, web] }
}

/// Ask everywhere at once. The first in the list wins if it answers at all soon after the others.
async fn first_of(urls: &[String]) -> Result<Found, String> {
    let mut asking: FuturesUnordered<_> =
        urls.iter().enumerate().map(|(i, url)| async move { (i, query_info(url).await) }).collect();
    let mut errors = vec![None; urls.len()];
    let mut best: Option<(usize, Found)> = None;
    let mut until = Instant::now() + QUERY_TIMEOUT * 3; // each one ends by itself
    while let Ok(Some((i, r))) = tokio::time::timeout_at(until.into(), asking.next()).await {
        match r {
            Ok(found) => {
                if best.is_none() {
                    until = Instant::now() + BETTER_GRACE;
                }
                if best.as_ref().is_none_or(|(b, _)| i < *b) {
                    best = Some((i, found));
                }
            }
            Err(e) => errors[i] = Some(e),
        }
        // nothing better can come any more
        if best.as_ref().is_some_and(|(b, _)| errors[..*b].iter().all(Option::is_some)) {
            break;
        }
    }
    match best {
        Some((_, found)) => Ok(found),
        None => Err(why_nowhere(urls, &errors.into_iter().map(|e| e.unwrap_or_else(|| "no answer".into())).collect::<Vec<_>>())),
    }
}

/// One reason for a player out of those of all `candidates`.
fn why_nowhere(urls: &[String], errors: &[String]) -> String {
    // a web server that knows the server says it best
    if let Some(e) = errors.iter().find(|e| e.contains("the server is down;") || e.contains("too many connections")) {
        return e.clone();
    }
    // "needs the other scheme" helps nobody who typed none, nor does port 80, which nobody named
    let mut said: Vec<(&String, &String)> =
        urls.iter().zip(errors).take(2).filter(|(_, e)| !mp_relay::is_wrong_scheme(e)).collect();
    if said.is_empty() {
        said = urls.iter().zip(errors).take(2).collect();
    }
    if said.iter().all(|(_, e)| *e == said[0].1) {
        return said[0].1.clone();
    }
    said.iter().rev().map(|(url, e)| format!("{url}: {e}")).collect::<Vec<_>>().join("; ")
}

/// Log in once to check the password (wrong ones are counted: the server locks out an
/// address after a few for a minute).
pub async fn check_login(url: &str, password: &str) -> Result<(), String> {
    let mut ws = mp_relay::connect(url, QUERY_TIMEOUT).await?;
    let r = mp_relay::login(&mut ws, password).await;
    let _ = ws.close(None).await;
    // the two answers of the server a player meets
    r.map_err(|e| match e.as_str() {
        "wrong password" => tr("wrong password", "falsches Passwort").into(),
        "too many wrong passwords: wait a minute" => {
            tr("too many wrong passwords: wait a minute", "zu viele falsche Passwörter: warte eine Minute").into()
        }
        _ => e,
    })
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
            return games::GAME_PROCESSES.iter().any(|p| text.contains(&format!("\"{}\"", p.to_ascii_lowercase())));
        }
        false
    }
    #[cfg(target_os = "linux")]
    {
        games::running(&games::game_processes())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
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
    let r = {
        use std::process::{Command, Stdio};
        // Steam writes a lot into the terminal the launcher may run in
        let open = |program: &str| Command::new(program).arg(&url).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        open("xdg-open").or_else(|_| open("steam"))
    };
    r.map(|_| ()).map_err(|e| format!("{}: {e}", tr("could not start Steam", "Steam konnte nicht gestartet werden")))
}

// -- Play ------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct PlayOptions {
    /// as typed (`find_server`)
    pub address: String,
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
    /// the relay runs and the launch file is written: the game may join the server at `url`
    Ready { url: String },
    Relay(RelayEvent),
}

/// Ask the server, check the mod, start the relay, write the launch file, start the
/// game; then relay until `stop` turns true. The launch file is cleared at the end.
pub async fn play(opts: PlayOptions, report: mpsc::UnboundedSender<Report>, stop: watch::Receiver<bool>) -> Result<(), String> {
    let say = |r: Report| {
        let _ = report.send(r);
    };
    say(Report::Step(tr("Asking the server", "Frage den Server").into()));
    let Found { url, info, ping, .. } = find_server(&opts.address).await.map_err(|e| format!("{}: {e}", opts.address))?;
    say(Report::Log(format!(
        "{}: map {}, {}/{} players, {ping} ms, at {url}",
        info.name, info.map, info.players, info.max_players
    )));
    if info.players >= info.max_players && info.max_players > 0 {
        return Err(tr("the server is full", "der Server ist voll").into());
    }
    let password = if info.password {
        let Some(pw) = opts.password.as_deref().filter(|p| !p.is_empty()) else {
            return Err(tr("this server needs a password", "dieser Server braucht ein Passwort").into());
        };
        say(Report::Step(tr("Logging in", "Melde an").into()));
        check_login(&url, pw).await?;
        say(Report::Log("Password accepted.".into()));
        Some(pw.to_string())
    } else {
        None
    };

    say(Report::Step(tr("Checking the mod", "Prüfe die Mod").into()));
    let dir = mod_dir(&opts.game_dir);
    // players have the mod's pak; its Lua files in a folder are for development
    let loose = dir.join("mod.lua").is_file();
    if !loose {
        if let Some(old) = repair_pak_name(&opts.game_dir)? {
            say(Report::Log(format!("Renamed {} to {MOD_NAME}_v1.pak: the game doesn't load it with a number in the name.", old.display())));
        }
    }
    let pak = installed_pak(&opts.game_dir);
    if pak.is_some() {
        for other in numbered_paks(&opts.game_dir) {
            say(Report::Log(format!(
                "Warning: the game doesn't load {}. If it is the newer download, replace {MOD_NAME}_v1.pak with it, otherwise delete it.",
                other.display()
            )));
        }
    }
    match (&pak, loose) {
        (None, false) => {
            let mods = opts.game_dir.join("Mods");
            return Err(if german() {
                format!("die Mod ist nicht installiert: kopiere {MOD_NAME}_v1.pak nach {}", mods.display())
            } else {
                format!("the mod is not installed: copy {MOD_NAME}_v1.pak into {}", mods.display())
            });
        }
        (Some(p), false) => say(Report::Log(format!("Using the installed mod {}.", p.display()))),
        (None, true) => say(Report::Log(format!("Using the mod's Lua files in {}.", dir.display()))),
        (Some(p), true) => say(Report::Log(format!(
            "Warning: the Lua files in {} replace the scripts of {}. Delete that folder to use the pak alone.",
            dir.display(),
            p.display()
        ))),
    }

    let wanted = mods::wanted(&info.mods)?;
    let installed = if wanted.is_empty() {
        None
    } else {
        say(Report::Step(tr("Comparing your mods with the server's", "Vergleiche deine Mods mit denen des Servers").into()));
        let (mods_dir, w) = (opts.game_dir.join("Mods"), wanted.clone());
        let read = tokio::task::spawn_blocking(move || {
            let installed = mods::installed(&mods_dir, &w)?;
            match mods::complaint(&mods_dir, &w, &installed) {
                Some(why) => Err(why),
                None => Ok(installed),
            }
        });
        let installed = read.await.map_err(|e| e.to_string())??;
        let names: Vec<&str> = installed.iter().map(|m| m.name.as_str()).collect();
        say(Report::Log(format!("Same version as the server's: {}.", if names.is_empty() { "no mods needed".into() } else { names.join(", ") })));
        Some(installed)
    };

    // only a hint, for a server without checksums: the pak may have another name
    if let Some(name) = info.map_mod.as_deref().filter(|n| wanted.is_empty() && mp_proto::mods::is_mod_name(n) && !has_mod(&opts.game_dir, n)) {
        say(Report::Log(format!(
            "Warning: this server's map needs the mod {name}, and there is no {name}_v1.pak in {}.",
            opts.game_dir.join("Mods").display()
        )));
    }

    say(Report::Step(tr("Starting the relay", "Starte das Relay").into()));
    let server_at = url.clone();
    let cfg = RelayConfig {
        server: url,
        port: opts.relay_port,
        bind: "0.0.0.0".into(),
        local_only: true,
        password,
        mods: installed,
    };
    let (relay_tx, mut relay_rx) = mpsc::unbounded_channel::<RelayEvent>();
    let (call_tx, call_rx) = mpsc::unbounded_channel::<SocketAddr>();
    let mut relay = tokio::spawn(mp_relay::run(cfg, relay_tx, Some(call_rx), stop.clone()));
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
                Ok(Ok(())) => tr("the relay stopped", "das Relay wurde beendet").into(),
                Err(e) => e.to_string(),
            });
        }
    }

    let id = new_launch_id();
    write_launch(&opts.game_dir, &id, opts.relay_port, &opts.name)
        .map_err(|e| format!("{} {}: {e}", tr("writing MP_Launch.lua in", "MP_Launch.lua schreiben in"), opts.game_dir.display()))?;
    if opts.start_game {
        if game_running() {
            say(Report::Log("The game is running: it joins from the main menu.".into()));
        } else {
            start_game()?;
            say(Report::Log("Starting SubwaySim 2 through Steam...".into()));
        }
    }
    say(Report::Ready { url: server_at });
    say(Report::Step(tr("Waiting for the game", "Warte auf das Spiel").into()));

    // the game's search may not reach the relay: look for its sockets and have them called
    let (open_tx, mut open_rx) = mpsc::unbounded_channel::<Vec<SocketAddr>>();
    tokio::spawn(async move {
        loop {
            let open = tokio::task::spawn_blocking(|| games::udp_sockets(&games::game_processes())).await;
            if open_tx.send(open.unwrap_or_default()).is_err() {
                return; // not playing any more
            }
            tokio::time::sleep(games::CALL_INTERVAL).await;
        }
    });
    let mut caller = games::Caller::default();

    let result = loop {
        tokio::select! {
            ev = relay_rx.recv() => match ev {
                Some(ev) => {
                    let called = caller.on_event(&ev);
                    say(Report::Relay(ev));
                    if called {
                        say(Report::Log(
                            "The game's search did not get here (a VPN or an inactive network adapter?), but it answered a direct call.".into(),
                        ));
                    }
                }
                None => break Ok(()),
            },
            Some(open) = open_rx.recv() => {
                for game in caller.due(open, Instant::now()) {
                    let _ = call_tx.send(game);
                }
            }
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
        assert_eq!(server_url("example.org/mp"), "ws://example.org:47820/mp");
        // copied from the browser that shows the live map
        assert_eq!(server_url("https://example.org/berlin-1/"), "wss://example.org/berlin-1/");
        assert_eq!(server_url("http://example.org:47820/"), "ws://example.org:47820/");
        assert_eq!(server_url("HTTP://example.org/berlin-1"), "ws://example.org:80/berlin-1");
        assert_eq!(lua_quote("a\"b\\c\nd"), "\"a\\\"b\\\\c d\"");
    }

    #[test]
    fn other_schemes() {
        let other = |a: &str| other_scheme(a).unwrap_or_default();
        assert_eq!(other("ws://example.org/mp"), "wss://example.org/mp");
        assert_eq!(other("http://example.org:81/mp"), "wss://example.org:81/mp");
        assert_eq!(other("wss://example.org/mp"), "ws://example.org:47820/mp");
        assert_eq!(other("https://example.org:444"), "ws://example.org:444");
        assert_eq!(other("ftp://example.org"), "");
    }

    #[test]
    fn where_a_server_may_be() {
        assert_eq!(candidates(" example.org "), ["wss://example.org", "ws://example.org:47820", "ws://example.org:80"]);
        assert_eq!(candidates("example.org/b"), ["wss://example.org/b", "ws://example.org:47820/b", "ws://example.org:80/b"]);
        assert_eq!(candidates("192.168.1.20")[1], "ws://192.168.1.20:47820");
        assert_eq!(candidates("example.org:5000/b"), ["wss://example.org:5000/b", "ws://example.org:5000/b"]);
        assert_eq!(candidates("[::1]:9"), ["wss://[::1]:9", "ws://[::1]:9"]);
    }

    #[test]
    fn one_reason() {
        let why = |errors: [&str; 3]| why_nowhere(&candidates("a.example"), &errors.map(String::from));
        let (tls, down) = ("no encrypted connection: ... needs ws:// instead of wss:// (...)", "the server is down; only ... (HTTP 502)");
        assert_eq!(why(["no answer", "no answer", "refused"]), "no answer");
        assert_eq!(why([tls, "refused", "check the path"]), "refused");
        assert_eq!(why(["refused", "refused", down]), down);
        assert_eq!(why(["check the path", "refused", "check the path"]), "ws://a.example:47820: refused; wss://a.example: check the path");
    }

    /// A stand-in for a server on a port of its own. It answers every request with `answer`
    /// after `delay`; without an answer it refuses with HTTP 502.
    async fn stand_in(answer: Option<&'static str>, delay: Duration) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut first = [0; 1];
                    // a TLS attempt: closed at once, as the server does
                    if s.peek(&mut first).await.is_err() || first[0] != b'G' {
                        return;
                    }
                    let Some(answer) = answer else {
                        let _ = s.read(&mut [0; 4096]).await;
                        let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n").await;
                        return;
                    };
                    let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else { return };
                    while let Some(Ok(m)) = ws.next().await {
                        if m.is_text() {
                            tokio::time::sleep(delay).await;
                            let _ = ws.send(Message::Text(answer.into())).await;
                        }
                    }
                });
            }
        });
        host
    }

    const NOW: Duration = Duration::ZERO;
    const A: Option<&str> = Some(r#"{"type":"info","name":"A"}"#);
    const B: Option<&str> = Some(r#"{"type":"info","name":"B"}"#);

    #[tokio::test]
    async fn the_encrypted_one_wins() {
        let ws = |host: &str| format!("ws://{host}");
        let name = |r: Result<Found, String>| r.map(|f| f.info.name);
        let (a, b, down) = (ws(&stand_in(A, NOW).await), ws(&stand_in(B, NOW).await), ws(&stand_in(None, NOW).await));
        let found = first_of(&[a.clone(), b.clone()]).await.unwrap();
        assert_eq!((found.info.name.as_str(), &found.url), ("A", &a), "both answer");
        assert_eq!(name(first_of(&[down.clone(), b.clone()]).await).unwrap(), "B");
        assert_eq!(name(first_of(&[a.clone(), down.clone()]).await).unwrap(), "A");
        let slow = ws(&stand_in(A, BETTER_GRACE / 3).await);
        assert_eq!(name(first_of(&[slow.clone(), b.clone()]).await).unwrap(), "A", "a bit later than the open one");
        let start = Instant::now();
        let silent = ws(&stand_in(A, QUERY_TIMEOUT * 2).await);
        assert_eq!(name(first_of(&[silent.clone(), b.clone()]).await).unwrap(), "B");
        assert!(start.elapsed() < QUERY_TIMEOUT, "doesn't wait for one that is silent");
        // the third counts only without the others
        assert_eq!(name(first_of(&[down.clone(), down.clone(), b.clone()]).await).unwrap(), "B");
        assert_eq!(name(first_of(&[down.clone(), slow.clone(), b.clone()]).await).unwrap(), "A");
        // something else than a server is none
        let chat = ws(&stand_in(Some(r#"{"type":"hello","name":"Chat"}"#), NOW).await);
        assert_eq!(name(first_of(&[chat.clone(), b.clone()]).await).unwrap(), "B");
        assert!(name(first_of(&[chat.clone(), chat.clone()]).await).unwrap_err().contains("no multiplayer server"));
    }

    #[tokio::test]
    async fn finds_servers_as_typed() {
        let (up, down) = (stand_in(A, NOW).await, stand_in(None, NOW).await);
        for address in [up.clone(), format!("ws://{up}"), format!("http://{up}/"), format!(" {up}/berlin-1 ")] {
            let found = find_server(&address).await.unwrap();
            assert!(found.info.name == "A" && found.url.starts_with(&format!("ws://{up}")), "{address}: {}", found.url);
        }
        // encrypted was asked for: no open connection, only a hint
        for address in [format!("wss://{up}"), format!("https://{up}")] {
            let e = find_server(&address).await.unwrap_err();
            assert!(e.contains(&format!("A server answers at ws://{up}, without encryption")), "{e}");
        }
        // the reason, not that TLS isn't there either
        for address in [down.clone(), format!("ws://{down}")] {
            let e = find_server(&address).await.unwrap_err();
            assert!(e.starts_with("the server is down") && !e.contains("ws://"), "{e}");
        }
        let e = find_server(&format!("wss://{down}")).await.unwrap_err();
        assert!(!e.contains("A server answers"), "{e}");
        assert!(find_server("ftp://example.org").await.unwrap_err().contains("must start with ws://"));
    }

    #[test]
    fn the_players_key() {
        let game = std::env::temp_dir().join(format!("mp_launcher_key_{}", std::process::id()));
        std::fs::create_dir_all(&game).unwrap();
        assert_eq!(player_key(&game), None);
        // as the game saves it, with a byte order mark
        std::fs::write(game.join("MP_Key.lua"), "\u{feff}return { key = \"0123456789abcdef0123456789abcdef\" };").unwrap();
        assert_eq!(player_key(&game).as_deref(), Some("0123456789abcdef0123456789abcdef"));
        std::fs::write(game.join("MP_Key.lua"), "return { key = \"short\" };").unwrap();
        assert_eq!(player_key(&game), None);
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn mod_paks() {
        let game = std::env::temp_dir().join(format!("mp_launcher_paks_{}", std::process::id()));
        let mods = game.join("Mods");
        std::fs::create_dir_all(mods.join(MOD_NAME)).unwrap(); // a loose folder is no pak
        assert_eq!(installed_pak(&game), None);
        for f in ["SWS2_MultiplayerServerExport_v1.pak", "SWS2_Multiplayer_v1.pak.disabled", "SWS2_Multiplayer.pak", "Other_v1.pak"] {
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
        assert!(!has_mod(&game, "../Mods/Loose") && !has_mod(&game, r".\Loose"), "no names of mods");
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn numbered_downloads() {
        for good in ["SWS2_Multiplayer_v1 (1).pak", "SWS2_Multiplayer_v1(2).pak", "SWS2_Multiplayer_v1 (1) (12).pak"] {
            assert!(is_numbered_pak(good), "{good}");
        }
        for bad in [
            "SWS2_Multiplayer_v1.pak",
            "SWS2_Multiplayer_v1 (1).pak.disabled",
            "SWS2_Multiplayer_v1 ().pak",
            "SWS2_Multiplayer_v1 (old).pak",
            "SWS2_MultiplayerServerExport_v1 (1).pak",
            "Other_v1 (1).pak",
        ] {
            assert!(!is_numbered_pak(bad), "{bad}");
        }

        let game = std::env::temp_dir().join(format!("mp_launcher_numbered_{}", std::process::id()));
        let mods = game.join("Mods");
        std::fs::create_dir_all(&mods).unwrap();
        assert_eq!(repair_pak_name(&game), Ok(None));
        let (right, first, second) =
            (mods.join("SWS2_Multiplayer_v1.pak"), mods.join("SWS2_Multiplayer_v1 (1).pak"), mods.join("SWS2_Multiplayer_v1 (2).pak"));
        let write = |path: &Path, text: &str, age: u64| {
            std::fs::write(path, text).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
        };
        write(&first, "new", 10);
        write(&second, "old", 100);
        assert_eq!(repair_pak_name(&game), Ok(Some(first.clone())), "the newest");
        assert_eq!(installed_pak(&game), Some(right.clone()));
        assert_eq!(std::fs::read_to_string(&right).unwrap(), "new");
        assert_eq!(repair_pak_name(&game), Ok(None), "nothing is replaced");
        assert!(!first.exists() && second.exists() && std::fs::read_to_string(&right).unwrap() == "new");
        let _ = std::fs::remove_dir_all(&game);
    }
}
