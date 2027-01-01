//! Discord Rich Presence: what the player does, on their Discord profile, as long as the
//! launcher is open.
//!
//! Discord runs a local pipe for this; no login, no secret, no library. A frame is an opcode
//! and a length (both u32, little endian) and JSON. The pipe has a thread of its own, so a
//! Discord that is missing, closed, restarted or stuck never holds up the launcher.
//!
//! What is shown: "In the launcher", "Joining" a server, and on a server what the player does
//! (`follow` asks the server: drives, walks or rides) above its name and player count, in German
//! on a German Windows and in English otherwise. The server's address is never shown.
//!
//! The idea, the pipe's protocol and what is shown of a train are from PaiinzZ's fork.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::core::{self, Found, ServerInfo};
use crate::lang;

/// The application at discord.com/developers whose name and pictures Discord shows (public,
/// not a secret). MP_DISCORD_APP_ID overrides it, for trying another one; empty: no presence.
const APPLICATION_ID: &str = "1586421741595525142";
/// The picture's key among the application's art assets.
const LOGO: &str = "logo";
/// The small pictures in the logo's corner, art assets too: what the player does.
const DRIVE: &str = "drive";
const WALK: &str = "walk";
const RIDE: &str = "ride";

/// Discord is told again this often, in case it was closed or restarted.
const REFRESH: Duration = Duration::from_secs(15);
/// How often the server is asked during a session.
const ASK: Duration = Duration::from_secs(10);
/// After this many questions without an answer the server isn't shown any more.
const FAILURES: u32 = 3;
/// The mod cuts names to this many bytes (MP_Config.MAX_NAME_LENGTH).
const NAME_BYTES: usize = 32;
const TITLE: &str = "SubwaySim 2 Multiplayer";

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const PING: u32 = 3;
const PONG: u32 = 4;
const MAX_FRAME: usize = 64 * 1024;

fn application_id() -> String {
    std::env::var("MP_DISCORD_APP_ID").unwrap_or_else(|_| APPLICATION_ID.into()).trim().to_string()
}

// -- the words -------------------------------------------------------------------------------

/// Our words in what is shown; names of servers, lines and stations stay as they are.
#[derive(Debug)]
pub struct Texts {
    launcher: &'static str,
    joining: &'static str,
    joining_a_server: &'static str,
    driving: &'static str,
    next: &'static str,
    at: &'static str,
    course: &'static str,
    on_foot_at: &'static str,
    on_foot: &'static str,
    riding: &'static str,
    on_server: &'static str,
}

const ENGLISH: Texts = Texts {
    launcher: "In the launcher",
    joining: "Joining",
    joining_a_server: "Joining a server",
    driving: "Driving",
    next: "Next:",
    at: "At",
    course: "course",
    on_foot_at: "On foot at",
    on_foot: "On foot",
    riding: "Riding along",
    on_server: "On the server",
};

const GERMAN: Texts = Texts {
    launcher: "Im Launcher",
    joining: "Tritt bei",
    joining_a_server: "Tritt einem Server bei",
    driving: "F\u{e4}hrt",
    next: "N\u{e4}chster:",
    at: "Halt:",
    course: "Kurs",
    on_foot_at: "Zu Fu\u{df} auf",
    on_foot: "Zu Fu\u{df} unterwegs",
    riding: "F\u{e4}hrt mit",
    on_server: "Auf dem Server",
};

/// The texts in the launcher's language.
pub fn texts() -> &'static Texts {
    if lang::german() { &GERMAN } else { &ENGLISH }
}

// -- what is shown ---------------------------------------------------------------------------

/// "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil" -> "Berlin Grossprofil"
fn map_title(map: &str) -> String {
    map.rsplit('.').next().unwrap_or("").replace('_', " ").trim().to_string()
}

/// Discord takes 2 to 128 characters, or no field at all.
fn field(text: &str) -> Option<String> {
    let text: String = text.trim().chars().take(128).collect();
    (text.chars().count() >= 2).then_some(text)
}

fn activity(details: &str, state: &str, hover: &str) -> Value {
    let mut activity = json!({"assets": {"large_image": LOGO, "large_text": field(hover).unwrap_or_else(|| TITLE.into())}});
    for (key, text) in [("details", details), ("state", state)] {
        if let Some(text) = field(text) {
            activity[key] = text.into();
        }
    }
    activity
}

/// The launcher is open and nothing is played.
pub fn idle(t: &Texts) -> Value {
    activity(t.launcher, "", "")
}

/// Play was pressed and the player isn't on the server yet. `info`: the server's answer, if
/// there is one.
pub fn joining(t: &Texts, info: Option<&ServerInfo>) -> Value {
    match info.and_then(|info| field(&info.name)).filter(|name| name != TITLE) {
        Some(name) => activity(&name, t.joining, ""),
        None => activity(t.joining_a_server, "", ""),
    }
}

/// Is `listed`, from the server's player list, the launcher's `player`?
fn same_name(listed: &str, player: &str) -> bool {
    let mut end = player.len().min(NAME_BYTES);
    while !player.is_char_boundary(end) {
        end -= 1;
    }
    // a letter the mod has cut in half arrives as U+FFFD
    listed.trim_end_matches('\u{fffd}').trim() == player[..end].trim()
}

/// The first line while the player drives: "U8 \u{2192} Wittenau \u{b7} +2 min", the delay only when
/// late. Short, or Discord cuts it off.
fn driving_line(t: &Texts, train: &Value) -> String {
    let text = |key: &str| train[key].as_str().unwrap_or("").trim();
    let mut what = match (text("line"), text("to")) {
        ("", "") => t.driving.to_string(),
        ("", to) => format!("{} \u{2192} {to}", t.driving),
        (line, "") => format!("{} {line}", t.driving),
        (line, to) => format!("{line} \u{2192} {to}"),
    };
    let late = train["delay"].as_f64().unwrap_or(0.0);
    if late >= 1.0 {
        what = format!("{what} \u{b7} +{:.0} min", late.floor());
    }
    what
}

/// The stop the driven train is at or runs to.
fn driving_stop(t: &Texts, train: &Value) -> Option<String> {
    let next = train["next"].as_str().map(str::trim).filter(|n| !n.is_empty())?;
    let at = if train["atStation"] == true { t.at } else { t.next };
    Some(format!("{at} {next}"))
}

/// What there is of the parts, with dots between.
fn joined(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" \u{b7} ")
}

/// The second line on a server: "Berlin #1 \u{b7} 3/16". The map stands in for a server nobody
/// has named: that one is called like the game, which Discord shows above already.
fn server_line(info: &ServerInfo, map: &str) -> String {
    let name = info.name.trim();
    let place = if name != TITLE && field(name).is_some() { name } else { map };
    let counted = info.players > 0 && info.max_players >= info.players;
    let count = if counted { format!("{}/{}", info.players, info.max_players) } else { String::new() };
    joined([place.to_string(), count])
}

/// Behind the corner picture while the player drives: "H97 / 01 \u{b7} course 3".
fn driving_facts(t: &Texts, train: &Value) -> String {
    let mut facts: Vec<String> = Vec::new();
    if let Some(kind) = train["type"].as_str().filter(|k| !k.is_empty()) {
        facts.push(kind.to_string());
    }
    if let Some(course) = train["course"].as_u64().filter(|&c| c > 0) {
        facts.push(format!("{} {course}", t.course));
    }
    if facts.is_empty() { t.driving.to_string() } else { joined(facts) }
}

/// A session as Discord shows it.
pub struct Session {
    texts: &'static Texts,
    /// Unix seconds the player was first seen on the server; None: not on it
    since: Option<u64>,
    /// they have been on it
    was_on: bool,
}

impl Session {
    pub fn new(texts: &'static Texts) -> Session {
        Session { texts, since: None, was_on: false }
    }

    /// What to show by the server's answer (`core::query_presence`).
    pub fn activity(&mut self, found: &Found, player: &str, now: u64) -> Value {
        let (t, info) = (self.texts, &found.info);
        // null: not on the server. No "you" at all: no key yet, or an older server
        let you = found.raw.get("you");
        let on = match you {
            Some(you) => you.is_object(),
            None => info.player_names.iter().any(|n| same_name(n, player)),
        };
        if !on {
            self.since = None;
            return if self.was_on { idle(t) } else { joining(t, Some(info)) };
        }
        self.was_on = true;
        let since = *self.since.get_or_insert(now);

        let map = map_title(&info.map);
        let server = server_line(info, &map);
        let train = you.map(|y| &y["driving"]).filter(|t| t.is_object());
        let station = you.and_then(|y| y["station"].as_str());
        let is = |what: &str| you.is_some_and(|y| y[what] == true);
        // the first line, and the corner picture with its words
        let (what, corner) = match (train, station) {
            (Some(train), _) => (driving_line(t, train), Some((DRIVE, driving_facts(t, train)))),
            (None, Some(station)) => (format!("{} {station}", t.on_foot_at), Some((WALK, t.on_foot.to_string()))),
            (None, None) if is("onFoot") => (t.on_foot.to_string(), Some((WALK, t.on_foot.to_string()))),
            (None, None) if is("riding") => (t.riding.to_string(), Some((RIDE, t.riding.to_string()))),
            (None, None) => (t.on_server.to_string(), None),
        };
        // behind the logo: the map, and before it the stop of a driven train
        let behind = joined(train.and_then(|train| driving_stop(t, train)).into_iter().chain([map]));
        let mut shown = activity(&what, &server, &behind);
        if let Some((picture, words)) = corner {
            shown["assets"]["small_image"] = picture.into();
            if let Some(words) = field(&words) {
                shown["assets"]["small_text"] = words.into();
            }
        }
        shown["timestamps"] = json!({"start": since});
        shown
    }
}

/// Keeps the presence up to date for a session; ends when it is aborted. `wake`: look at once
/// (the game's connection has closed or opened).
pub async fn follow(presence: Arc<Presence>, url: String, game_dir: PathBuf, player: String, wake: Arc<Notify>) {
    let mut session = Session::new(texts());
    let mut failures = 0;
    loop {
        // read every time: the mod makes the key at the first join
        let key = core::player_key(&game_dir);
        match core::query_presence(&url, key.as_deref()).await {
            Ok(found) => {
                failures = 0;
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
                presence.show(session.activity(&found, &player, now));
            }
            // the server may be busy: only several in a row count
            Err(_) => {
                failures += 1;
                if failures == FAILURES {
                    presence.show(idle(texts()));
                }
            }
        }
        let _ = tokio::time::timeout(ASK, wake.notified()).await;
    }
}

// -- the pipe --------------------------------------------------------------------------------

fn write_frame(pipe: &mut impl Write, op: u32, body: &Value) -> io::Result<()> {
    let text = body.to_string();
    let mut out = Vec::with_capacity(8 + text.len());
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    pipe.write_all(&out)?; // in one piece: Discord reads message by message
    pipe.flush()
}

fn read_frame(pipe: &mut impl Read) -> io::Result<(u32, Value)> {
    let mut head = [0; 8];
    pipe.read_exact(&mut head)?;
    let number = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let (op, length) = (number(0), number(4) as usize);
    if length > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; length];
    pipe.read_exact(&mut body)?;
    Ok((op, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

/// Send a frame and wait for Discord's answer to it.
fn exchange(pipe: &mut (impl Read + Write), op: u32, body: &Value) -> io::Result<()> {
    write_frame(pipe, op, body)?;
    loop {
        match read_frame(pipe)? {
            (FRAME, answer) if answer["evt"] == "ERROR" => return Err(io::Error::other(answer["data"]["message"].to_string())),
            (FRAME, _) => return Ok(()),
            (PING, body) => write_frame(pipe, PONG, &body)?,
            // it closes the pipe, e.g. for an unknown application
            (_, why) => return Err(io::Error::other(why["message"].to_string())),
        }
    }
}

#[cfg(windows)]
fn open() -> Option<std::fs::File> {
    (0..10).find_map(|i| std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\discord-ipc-{i}")).ok())
}

#[cfg(unix)]
fn open() -> Option<std::os::unix::net::UnixStream> {
    let set = ["XDG_RUNTIME_DIR", "TMPDIR"].iter().filter_map(std::env::var_os).map(std::path::PathBuf::from);
    open_in(set.chain(["/tmp".into()]))
}

/// Discord's socket in one of these folders. A sandboxed Discord has it in a folder of its own below:
/// the Flatpak one forwards it there, the Snap one only sees that folder.
#[cfg(unix)]
fn open_in(dirs: impl Iterator<Item = std::path::PathBuf>) -> Option<std::os::unix::net::UnixStream> {
    const FOLDERS: [&str; 3] = ["", "app/com.discordapp.Discord", "snap.discord"];
    dirs.flat_map(|dir| FOLDERS.map(|folder| dir.join(folder)))
        .flat_map(|dir| (0..10).map(move |i| dir.join(format!("discord-ipc-{i}"))))
        .find_map(|socket| std::os::unix::net::UnixStream::connect(socket).ok())
}

enum Order {
    Show(Value),
    Enable(bool),
}

/// The pipe's thread. Ends when the orders do; Discord takes the presence down with the pipe.
fn run<S: Read + Write>(orders: mpsc::Receiver<Order>, open: impl Fn() -> Option<S>, id: &str, mut enabled: bool, refresh: Duration) {
    let mut wanted: Option<Value> = None;
    let mut pipe: Option<S> = None;
    let mut count = 0u64;
    loop {
        match orders.recv_timeout(refresh) {
            Ok(Order::Show(activity)) => wanted = Some(activity),
            Ok(Order::Enable(on)) => enabled = on,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        let Some(activity) = wanted.as_ref().filter(|_| enabled) else {
            pipe = None; // closed: nothing is shown any more
            continue;
        };
        if pipe.is_none() {
            pipe = open().and_then(|mut p| exchange(&mut p, HANDSHAKE, &json!({"v": 1, "client_id": id})).ok().map(|()| p));
        }
        let Some(p) = pipe.as_mut() else { continue }; // no Discord: with the next refresh
        count += 1;
        let command = json!({
            "cmd": "SET_ACTIVITY",
            "args": {"pid": std::process::id(), "activity": activity},
            "nonce": count.to_string(),
        });
        if exchange(p, FRAME, &command).is_err() {
            pipe = None;
        }
    }
}

/// The player's presence on Discord. Nothing here waits for Discord.
pub struct Presence {
    orders: Option<mpsc::Sender<Order>>,
}

impl Presence {
    pub fn new(enabled: bool) -> Presence {
        let id = application_id();
        if id.is_empty() {
            return Presence { orders: None };
        }
        let (orders, receiver) = mpsc::channel();
        let started = std::thread::Builder::new().name("discord".into()).spawn(move || run(receiver, open, &id, enabled, REFRESH));
        Presence { orders: started.is_ok().then_some(orders) }
    }

    /// Is there an application to show anything with?
    pub fn is_available(&self) -> bool {
        self.orders.is_some()
    }

    /// What Discord is to show.
    pub fn show(&self, activity: Value) {
        self.order(Order::Show(activity));
    }

    /// The player's setting; takes effect at once.
    pub fn enable(&self, on: bool) {
        self.order(Order::Enable(on));
    }

    fn order(&self, order: Order) {
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    fn info() -> ServerInfo {
        ServerInfo {
            name: "Berlin #1".into(),
            map: "Berlin".into(),
            players: 2,
            max_players: 16,
            player_names: vec!["Anna".into(), "Ben".into()],
            ..Default::default()
        }
    }

    /// An answer of the server; `you`: as it came, None: not at all.
    fn answer(info: ServerInfo, you: Option<Value>) -> Found {
        let raw = you.map_or_else(|| json!({}), |you| json!({"you": you}));
        Found { url: String::new(), info, raw, ping: 1 }
    }

    fn lines(a: &Value) -> (&str, &str) {
        (a["details"].as_str().unwrap_or(""), a["state"].as_str().unwrap_or(""))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn finds_discords_socket() {
        let dir = std::env::temp_dir().join(format!("mp-discord-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let found = || open_in(std::iter::once(dir.clone())).is_some();
        assert!(!found(), "no Discord runs");
        for folder in ["", "app/com.discordapp.Discord", "snap.discord"] {
            let socket = dir.join(folder).join("discord-ipc-0");
            std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
            let _discord = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            assert!(found(), "in {folder:?}");
            std::fs::remove_file(&socket).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn launcher_and_joining() {
        assert_eq!(lines(&idle(&ENGLISH)), ("In the launcher", ""));
        assert!(idle(&ENGLISH).get("timestamps").is_none());
        assert_eq!(lines(&joining(&ENGLISH, Some(&info()))), ("Berlin #1", "Joining"));
        assert_eq!(lines(&joining(&ENGLISH, None)), ("Joining a server", ""));
    }

    #[test]
    fn on_the_server() {
        let a = Session::new(&ENGLISH).activity(&answer(info(), Some(json!({}))), "Carl", 100);
        assert_eq!(lines(&a), ("On the server", "Berlin #1 \u{b7} 2/16"));
        assert_eq!(a["assets"]["large_text"], "Berlin");
        assert_eq!(a["timestamps"]["start"], 100);
        assert!(a.get("party").is_none(), "Discord would stick it onto the second line");
        // nothing says what they do: no corner picture
        assert!(a["assets"].get("small_image").is_none());
        let gesamt = ServerInfo { map: "mods.UBahnSimBerlin_Gesamt.Berlin_Grossprofil".into(), ..info() };
        let a = Session::new(&ENGLISH).activity(&answer(gesamt, Some(json!({}))), "Ben", 1);
        assert_eq!(a["assets"]["large_text"], "Berlin Grossprofil");
        // a server without a name of its own: the game's name isn't said twice
        let unnamed = ServerInfo { name: TITLE.into(), ..info() };
        let a = Session::new(&ENGLISH).activity(&answer(unnamed.clone(), Some(json!({"station": "Hermannplatz"}))), "Ben", 1);
        assert_eq!(lines(&a), ("On foot at Hermannplatz", "Berlin \u{b7} 2/16"));
        assert_eq!(lines(&joining(&ENGLISH, Some(&unnamed))), ("Joining a server", ""));
        // a password doesn't hide the name: the server list shows it too
        let private = ServerInfo { password: true, ..info() };
        assert_eq!(lines(&joining(&ENGLISH, Some(&private))), ("Berlin #1", "Joining"));
        // too short or too long for Discord, and no count
        let odd = ServerInfo { name: "X".into(), map: "y".repeat(300), max_players: 0, ..info() };
        let a = Session::new(&ENGLISH).activity(&answer(odd, Some(json!({}))), "Ben", 1);
        assert_eq!(a["state"].as_str().unwrap(), "y".repeat(128));
    }

    #[test]
    fn driving_and_walking() {
        let train = json!({"line": "U8", "to": "Wittenau", "next": "Alexanderplatz", "atStation": false, "delay": 2.4, "type": "H97 / 01", "course": 3});
        let a = Session::new(&ENGLISH).activity(&answer(info(), Some(json!({"driving": train}))), "Anna", 1);
        assert_eq!(lines(&a), ("U8 \u{2192} Wittenau \u{b7} +2 min", "Berlin #1 \u{b7} 2/16"));
        assert_eq!(a["assets"]["large_text"], "Next: Alexanderplatz \u{b7} Berlin");
        assert_eq!((&a["assets"]["small_image"], &a["assets"]["small_text"]), (&json!("drive"), &json!("H97 / 01 \u{b7} course 3")));
        let there = json!({"line": "U8", "to": null, "next": "Wittenau", "atStation": true, "delay": 0.4, "type": "", "course": 0});
        let a = Session::new(&ENGLISH).activity(&answer(info(), Some(json!({"driving": there}))), "Anna", 1);
        assert_eq!(lines(&a), ("Driving U8", "Berlin #1 \u{b7} 2/16"));
        assert_eq!(a["assets"]["large_text"], "At Wittenau \u{b7} Berlin");
        assert_eq!(a["assets"]["small_text"], "Driving", "no type, no course");
        for (you, what, picture, words) in [
            (json!({"station": "Hermannplatz"}), "On foot at Hermannplatz", "walk", "On foot"),
            (json!({"onFoot": true}), "On foot", "walk", "On foot"),
            (json!({"riding": true}), "Riding along", "ride", "Riding along"),
        ] {
            let a = Session::new(&ENGLISH).activity(&answer(info(), Some(you)), "Anna", 1);
            assert_eq!(lines(&a), (what, "Berlin #1 \u{b7} 2/16"));
            assert_eq!((&a["assets"]["small_image"], &a["assets"]["small_text"]), (&json!(picture), &json!(words)));
        }
    }

    #[test]
    fn in_german() {
        let train = json!({"line": "U8", "to": "Wittenau", "next": "Alexanderplatz", "atStation": true, "delay": 0.0, "type": "H97 / 01", "course": 3});
        let a = Session::new(&GERMAN).activity(&answer(info(), Some(json!({"driving": train}))), "Anna", 1);
        assert_eq!(lines(&a), ("U8 \u{2192} Wittenau", "Berlin #1 \u{b7} 2/16"));
        assert_eq!(a["assets"]["large_text"], "Halt: Alexanderplatz \u{b7} Berlin");
        assert_eq!(a["assets"]["small_text"], "H97 / 01 \u{b7} Kurs 3");
        assert_eq!(lines(&joining(&GERMAN, Some(&info()))), ("Berlin #1", "Tritt bei"));
        assert_eq!(idle(&GERMAN)["details"], "Im Launcher");
    }

    #[test]
    fn from_joining_to_leaving() {
        let mut s = Session::new(&ENGLISH);
        let off = || answer(info(), Some(Value::Null));
        let on = || answer(info(), Some(json!({})));
        // the key says who: somebody else of this name is on already
        assert_eq!(s.activity(&off(), "Anna", 100)["state"], "Joining");
        assert_eq!(s.activity(&on(), "Anna", 130)["timestamps"]["start"], 130);
        assert_eq!(s.activity(&on(), "Anna", 190)["timestamps"]["start"], 130, "the time goes on");
        assert_eq!(s.activity(&off(), "Anna", 200), idle(&ENGLISH), "left");
        assert_eq!(s.activity(&on(), "Anna", 300)["timestamps"]["start"], 300, "back again");
    }

    #[test]
    fn an_older_server_is_asked_by_name() {
        let mut s = Session::new(&ENGLISH);
        assert_eq!(s.activity(&answer(info(), None), "Carl", 1)["state"], "Joining");
        assert_eq!(s.activity(&answer(info(), None), "Anna ", 2)["details"], "On the server");
        // the mod cuts at 32 bytes, also in the middle of a letter
        let long = "\u{c4}".repeat(20);
        assert!(same_name(&"\u{c4}".repeat(16), &long) && !same_name(&"\u{c4}".repeat(15), &long));
        assert!(same_name(&format!("x{}\u{fffd}", "\u{c4}".repeat(15)), &format!("x{long}")));
    }

    /// A stand-in for Discord's end of the pipe: answers every frame, unless it was closed.
    #[derive(Clone, Default)]
    struct Discord(Arc<Mutex<State>>);

    #[derive(Default)]
    struct State {
        got: Vec<(u32, Value)>,
        answers: VecDeque<u8>,
        gone: bool,
        open: usize,
    }

    struct Pipe(Discord);

    impl Discord {
        fn connect(&self) -> Option<Pipe> {
            let mut s = self.0.lock().unwrap();
            if s.gone {
                return None;
            }
            s.open += 1;
            Some(Pipe(self.clone()))
        }

        fn wait(&self, what: &str, until: impl Fn(&State) -> bool) {
            for _ in 0..500 {
                if until(&self.0.lock().unwrap()) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("{what}: {:?}", self.0.lock().unwrap().got);
        }
    }

    impl Drop for Pipe {
        fn drop(&mut self) {
            self.0 .0.lock().unwrap().open -= 1;
        }
    }

    impl Read for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut s = self.0 .0.lock().unwrap();
            let n = buf.len().min(s.answers.len());
            for b in &mut buf[..n] {
                *b = s.answers.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut s = self.0 .0.lock().unwrap();
            if s.gone {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let (op, body) = read_frame(&mut &buf[..])?;
            if op != PONG {
                // a ping comes first: it isn't the answer
                let mut answer = Vec::new();
                write_frame(&mut answer, PING, &json!({"n": 1}))?;
                write_frame(&mut answer, FRAME, &json!({"evt": if op == HANDSHAKE { "READY" } else { "" }}))?;
                s.answers.extend(answer);
            }
            s.got.push((op, body));
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn details(s: &State) -> Vec<&str> {
        s.got.iter().filter(|(op, _)| *op == FRAME).filter_map(|(_, b)| b["args"]["activity"]["details"].as_str()).collect()
    }

    #[test]
    fn follows_the_session_and_discord() {
        let discord = Discord::default();
        discord.0.lock().unwrap().gone = true; // not started yet
        let (orders, receiver) = mpsc::channel();
        let d = discord.clone();
        let thread = std::thread::spawn(move || run(receiver, || d.connect(), "42", true, Duration::from_millis(20)));

        orders.send(Order::Show(json!({"details": "one"}))).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        discord.0.lock().unwrap().gone = false;
        discord.wait("Discord starts later", |s| details(s).contains(&"one"));
        {
            let s = discord.0.lock().unwrap();
            assert_eq!((s.got[0].0, &s.got[0].1["client_id"]), (HANDSHAKE, &json!("42")));
            assert!(s.got.iter().any(|(op, b)| *op == PONG && b["n"] == 1), "pings are answered");
        }

        // closed and started again
        discord.0.lock().unwrap().gone = true;
        discord.wait("the pipe is given up", |s| s.open == 0);
        *discord.0.lock().unwrap() = State::default();
        discord.wait("shown again", |s| s.got.first().is_some_and(|g| g.0 == HANDSHAKE) && details(s).contains(&"one"));

        orders.send(Order::Enable(false)).unwrap();
        discord.wait("switched off", |s| s.open == 0);
        discord.0.lock().unwrap().got.clear();
        orders.send(Order::Show(json!({"details": "two"}))).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(discord.0.lock().unwrap().got.is_empty(), "nothing goes out while it is off");
        orders.send(Order::Enable(true)).unwrap();
        discord.wait("switched on", |s| details(s).contains(&"two"));

        orders.send(Order::Show(json!({"details": "three"}))).unwrap();
        discord.wait("the next one", |s| details(s).contains(&"three") && s.open == 1);
        drop(orders);
        thread.join().unwrap();
        assert_eq!(discord.0.lock().unwrap().open, 0, "closed with the launcher");
    }

    #[test]
    fn an_unknown_application_is_no_harm() {
        struct Refuses(io::Cursor<Vec<u8>>);
        impl Read for Refuses {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.0.read(buf)
            }
        }
        impl Write for Refuses {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut answer = Vec::new();
        write_frame(&mut answer, 2, &json!({"code": 4000, "message": "Invalid Client ID"})).unwrap();
        let e = exchange(&mut Refuses(io::Cursor::new(answer)), HANDSHAKE, &json!({})).unwrap_err();
        assert!(e.to_string().contains("Invalid Client ID"));
        assert!(!Presence { orders: None }.is_available());
    }
}
