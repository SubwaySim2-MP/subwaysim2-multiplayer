//! The launcher's window: server list (saved addresses and the LAN), player name, Play.
//!
//! The window never waits: queries and the Play flow run on a tokio runtime and write
//! into `Shared`, then ask egui to repaint.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};
use mp_relay::RelayEvent;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch, Notify};

use crate::core::{self, PlayOptions, Report, ServerInfo};
use crate::discord::{self, Presence};
use crate::lang::{german, tr};
use crate::update::{self, Note, Update};

const MAX_LOG: usize = 300;
const GREEN: Color32 = Color32::from_rgb(90, 190, 110);
const RED: Color32 = Color32::from_rgb(220, 90, 80);
// readable on the light and the dark theme
const AMBER: Color32 = Color32::from_rgb(205, 145, 30);
// the dialog's main button, with white text
const ACCENT: Color32 = Color32::from_rgb(0, 112, 200);

// -- settings --------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    /// saved server addresses as the player typed them
    pub servers: Vec<String>,
    /// URL of the server last played on
    pub last: Option<String>,
    /// passwords of servers that need one, by URL (stored as typed: a game server's
    /// password, not an account's)
    pub passwords: BTreeMap<String, String>,
    /// don't show the session on the player's Discord profile
    pub hide_from_discord: bool,
}

/// `%APPDATA%/SWS2_Multiplayer/launcher.json`, on Linux under `~/.config`
/// (MP_LAUNCHER_CONFIG overrides it).
fn settings_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("MP_LAUNCHER_CONFIG") {
        return Some(PathBuf::from(p));
    }
    Some(dirs::config_dir()?.join("SWS2_Multiplayer").join("launcher.json"))
}

impl Settings {
    /// Save an address and return the URL its server is known by. `example.org` and
    /// `ws://example.org:47820` are the same server: what was typed last counts, because only
    /// without a scheme the launcher looks for an encrypted connection.
    fn add(&mut self, address: &str) -> String {
        let url = core::server_url(address);
        match self.servers.iter_mut().find(|a| core::server_url(a) == url) {
            Some(saved) => *saved = address.to_string(),
            None => self.servers.push(address.to_string()),
        }
        url
    }

    pub fn load() -> Self {
        let mut s: Settings = settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if s.name.is_empty() {
            s.name = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "Player".into());
        }
        s
    }

    pub fn save(&self) {
        if let Some(p) = settings_path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(p, serde_json::to_string_pretty(self).unwrap_or_default());
        }
    }
}

// -- state shared with the background tasks --------------------------------------------------

#[derive(Default)]
struct Entry {
    /// as typed (saved) or the LAN address
    label: String,
    saved: bool,
    lan: bool,
    /// where it answered (core::find_server)
    found: Option<String>,
    info: Option<ServerInfo>,
    ping: Option<u64>,
    error: Option<String>,
    busy: bool,
}

impl Entry {
    /// What to connect to: as typed, or the URL of a server found on the LAN.
    fn address(&self, url: &str) -> String {
        if self.saved { self.label.clone() } else { url.to_string() }
    }

    fn answered(&mut self, found: core::Found) {
        self.found = Some(found.url);
        self.info = Some(found.info);
        self.ping = Some(found.ping);
        self.error = None;
    }
}

#[derive(Clone, PartialEq)]
enum Phase {
    Idle,
    Starting(String),
    Running { server: String, step: String, game: bool },
    Failed(String),
}

#[derive(Default)]
enum Updating {
    #[default]
    Nothing,
    Offered(Update),
    Installing {
        version: String,
        /// the launcher is replaced and starts again
        restarts: bool,
        missing: bool,
    },
    Failed(Update, String),
    /// the new launcher, to be started as this one closes
    Restart(PathBuf),
}

struct Shared {
    update: Updating,
    servers: BTreeMap<String, Entry>,
    scanning: bool,
    log: Vec<String>,
    log_file: Option<std::fs::File>,
    phase: Phase,
}

/// `launcher.log` next to the settings, for bug reports. The previous run's log is kept as
/// `launcher.old.log`.
fn open_log_file() -> Option<std::fs::File> {
    let path = settings_path()?.with_file_name("launcher.log");
    std::fs::create_dir_all(path.parent()?).ok()?;
    let _ = std::fs::rename(&path, path.with_file_name("launcher.old.log"));
    std::fs::File::create(path).ok()
}

/// `HH:MM:SS` UTC: no time zone data needed
fn utc_time() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60)
}

impl Shared {
    fn log(&mut self, text: impl Into<String>) {
        let text = text.into();
        if let Some(f) = &mut self.log_file {
            use std::io::Write;
            let _ = writeln!(f, "{} {text}", utc_time());
        }
        self.log.push(text);
        if self.log.len() > MAX_LOG {
            self.log.remove(0);
        }
    }
}

pub struct Launcher {
    rt: tokio::runtime::Runtime,
    shared: Arc<Mutex<Shared>>,
    settings: Settings,
    new_address: String,
    selected: Option<String>,
    /// the update dialog was put off: the banner stays
    update_later: bool,
    stop: Option<watch::Sender<bool>>,
    game_dir: Option<PathBuf>,
    presence: Arc<Presence>,
    ctx: egui::Context,
}

impl Launcher {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let settings = Settings::load();
        let mut servers = BTreeMap::new();
        for s in &settings.servers {
            servers.insert(core::server_url(s), Entry { label: s.clone(), saved: true, ..Default::default() });
        }
        let game_dir = core::game_dir();
        let mut shared = Shared { update: Updating::Nothing, servers, scanning: false, log: Vec::new(), log_file: open_log_file(), phase: Phase::Idle };
        let release = update::this_release().unwrap_or("(own build)");
        shared.log(format!("SWS2_Multiplayer launcher {release} (protocol {}), UTC times", mp_proto::PROTOCOL_VERSION));
        match &game_dir {
            Some(d) => shared.log(format!("Game folder: {}", d.display())),
            None => shared.log(format!("The game cannot be told to join: {}.", core::no_game_dir())),
        }
        let presence = Arc::new(Presence::new(!settings.hide_from_discord));
        presence.show(discord::idle(discord::texts()));
        let mut app = Self {
            rt,
            shared: Arc::new(Mutex::new(shared)),
            selected: settings.last.clone(),
            update_later: false,
            presence,
            settings,
            new_address: String::new(),
            stop: None,
            game_dir,
            ctx: cc.egui_ctx.clone(),
        };
        app.refresh();
        app.check_for_update();
        app
    }

    fn check_for_update(&self) {
        let Some(game_dir) = self.game_dir.clone() else { return };
        let (shared, ctx) = (self.shared.clone(), self.ctx.clone());
        self.rt.spawn_blocking(move || {
            let found = update::check(&game_dir);
            let mut s = shared.lock().unwrap();
            match found {
                Ok(found) if !found.is_empty() => {
                    s.log(format!("Release {} has an update: {}", found.version, found.what()));
                    s.update = Updating::Offered(found);
                }
                Ok(_) => {}
                // playing works without: only for the log
                Err(e) => s.log(format!("Update check failed: {e}")),
            }
            ctx.request_repaint();
        });
    }

    fn install_update(&mut self, found: Update) {
        let Some(game_dir) = self.game_dir.clone() else { return };
        // progress and a failure show in the dialog, also when started from the banner
        self.update_later = false;
        {
            let mut s = self.shared.lock().unwrap();
            s.log(format!("Installing release {}", found.version));
            let (version, restarts) = (found.version.clone(), found.launcher.is_some());
            s.update = Updating::Installing { version, restarts, missing: found.missing };
        }
        let (shared, ctx) = (self.shared.clone(), self.ctx.clone());
        self.rt.spawn_blocking(move || {
            let done = update::install(&found, &game_dir);
            let mut s = shared.lock().unwrap();
            s.update = match done {
                Ok(Some(launcher)) => Updating::Restart(launcher),
                Ok(None) => {
                    s.log("Installed.");
                    Updating::Nothing
                }
                Err(e) => {
                    s.log(format!("Update failed: {e}"));
                    Updating::Failed(found, e)
                }
            };
            ctx.request_repaint();
        });
    }

    /// Offers an update, if there is one: as a dialog, and once that is put off, as a line
    /// above the server list.
    fn update_offer(&mut self, ui: &mut egui::Ui, busy: bool) {
        let mut install = None;
        let mut restart = None;
        let mut later = self.update_later;
        let mut installing = None;
        {
            let s = self.shared.lock().unwrap();
            let (found, error) = match &s.update {
                Updating::Nothing => return,
                Updating::Offered(found) => (Some(found), None),
                Updating::Failed(found, e) => (Some(found), Some(e)),
                Updating::Installing { version, restarts, missing } => {
                    installing = Some((version.clone(), *restarts, *missing));
                    (None, None)
                }
                Updating::Restart(launcher) => {
                    restart = Some(launcher.clone());
                    (None, None)
                }
            };
            let title = |version: &str| format!("{} {version}", tr("Update available:", "Update verfügbar:"));
            match found {
                Some(found) if later => {
                    egui::Frame::new()
                        .fill(AMBER.gamma_multiply(0.12))
                        .stroke(egui::Stroke::new(1.0, AMBER.gamma_multiply(0.6)))
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                match found.missing {
                                    true => ui.label(mod_missing()),
                                    false => ui.label(title(&found.version)),
                                };
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    // opens the dialog again
                                    if ui.button(tr("Show", "Anzeigen")).clicked() {
                                        later = false;
                                    }
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
                _ => {
                    let frame = egui::Frame::popup(ui.style()).inner_margin(22).corner_radius(12);
                    let modal = egui::Modal::new(egui::Id::unique("update")).frame(frame).show(ui.ctx(), |ui| {
                        ui.set_width(420.0);
                        ui.spacing_mut().button_padding = egui::vec2(14.0, 6.0);
                        let Some(found) = found else {
                            if let Some((version, restarts, missing)) = &installing {
                                update_running(ui, version, *restarts, *missing);
                            }
                            return;
                        };
                        update_details(ui, found, error.map(String::as_str));
                        ui.add_space(16.0);
                        // not while playing: the game holds the pak, and a restart would end the session
                        if busy {
                            ui.label(RichText::new(tr("Close the game to update.", "Beende das Spiel, um zu aktualisieren.")).color(AMBER));
                            ui.add_space(6.0);
                        }
                        ui.horizontal(|ui| {
                            if let Some(page) = &found.page {
                                ui.hyperlink_to(tr("Release page", "Release-Seite"), page);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let text = match error {
                                    Some(_) => tr("Try again", "Erneut versuchen"),
                                    None if found.missing => tr("Install", "Installieren"),
                                    None => tr("Update now", "Jetzt aktualisieren"),
                                };
                                let main = egui::Button::new(RichText::new(text).strong().color(Color32::WHITE)).fill(ACCENT);
                                if ui.add_enabled(!busy, main).clicked() {
                                    install = Some(found.clone());
                                }
                                if ui.button(tr("Later", "Später")).clicked() {
                                    later = true;
                                }
                            });
                        });
                    });
                    // Esc or a click beside it, but not while installing
                    if found.is_some() && modal.should_close() {
                        later = true;
                    }
                }
            }
        }
        self.update_later = later;
        if let Some(found) = install {
            self.install_update(found);
        }
        if let Some(launcher) = restart {
            self.shared.lock().unwrap().update = Updating::Nothing;
            match std::process::Command::new(&launcher).spawn() {
                Ok(_) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                Err(e) => self.shared.lock().unwrap().log(format!("Please start {} again: {e}", launcher.display())),
            }
        }
    }

    fn query(&self, url: String) {
        let mut address = url.clone();
        if let Some(e) = self.shared.lock().unwrap().servers.get_mut(&url) {
            e.busy = true;
            address = e.address(&url);
        }
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let r = core::find_server(&address).await;
            let mut s = shared.lock().unwrap();
            if let Some(e) = s.servers.get_mut(&url) {
                e.busy = false;
                match r {
                    Ok(found) => e.answered(found),
                    Err(err) => {
                        e.found = None;
                        e.info = None;
                        e.ping = None;
                        e.error = Some(err);
                    }
                }
            }
            ctx.request_repaint();
        });
    }

    /// Ask every known server again and search the LAN.
    fn refresh(&mut self) {
        let urls: Vec<String> = self.shared.lock().unwrap().servers.keys().cloned().collect();
        for url in urls {
            self.query(url);
        }
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        {
            let mut s = shared.lock().unwrap();
            if s.scanning {
                return;
            }
            s.scanning = true;
        }
        let this_rt = self.rt.handle().clone();
        self.rt.spawn(async move {
            let found = core::scan_lan(Duration::from_millis(1500)).await;
            let mut new_urls = Vec::new();
            {
                let mut s = shared.lock().unwrap();
                s.scanning = false;
                match found {
                    Ok(list) => {
                        for lan in list {
                            let url = core::server_url(&lan.addr.ip().to_string());
                            let e = s.servers.entry(url.clone()).or_insert_with(|| Entry {
                                label: format!("{} (LAN)", lan.addr.ip()),
                                ..Default::default()
                            });
                            e.lan = true;
                            new_urls.push(url);
                        }
                    }
                    Err(e) => s.log(format!("LAN search failed: {e}")),
                }
            }
            ctx.request_repaint();
            for url in new_urls {
                let shared = shared.clone();
                let ctx = ctx.clone();
                this_rt.spawn(async move {
                    let r = core::query_info(&url).await;
                    let mut s = shared.lock().unwrap();
                    if let Some(e) = s.servers.get_mut(&url) {
                        match r {
                            // a saved one is asked by its address
                            Ok(found) if !e.saved || e.info.is_none() => e.answered(found),
                            Ok(_) => {}
                            Err(_) => e.error = Some(tr("on the LAN, but its WebSocket port does not answer", "im LAN, aber sein WebSocket-Port antwortet nicht").into()),
                        }
                    }
                    ctx.request_repaint();
                });
            }
        });
    }

    fn add_server(&mut self) {
        let address = self.new_address.trim().to_string();
        if address.is_empty() {
            return;
        }
        let url = self.settings.add(&address);
        self.settings.save();
        {
            let mut s = self.shared.lock().unwrap();
            let e = s.servers.entry(url.clone()).or_default();
            e.label = address;
            e.saved = true;
        }
        self.new_address.clear();
        self.selected = Some(url.clone());
        self.query(url);
    }

    fn remove_server(&mut self, url: &str) {
        self.settings.servers.retain(|a| core::server_url(a) != url);
        self.settings.save();
        let mut s = self.shared.lock().unwrap();
        let lan = s.servers.get(url).is_some_and(|e| e.lan);
        if lan {
            if let Some(e) = s.servers.get_mut(url) {
                e.saved = false;
            }
        } else {
            s.servers.remove(url);
        }
    }

    fn play(&mut self) {
        let Some(url) = self.selected.clone() else { return };
        let Some(game_dir) = self.game_dir.clone() else { return };
        let name = self.settings.name.trim().to_string();
        self.settings.last = Some(url.clone());
        self.settings.save();
        let (stop_tx, stop_rx) = watch::channel(false);
        self.stop = Some(stop_tx);
        let (server, address) = {
            let mut s = self.shared.lock().unwrap();
            let entry = s.servers.get(&url);
            // from the server's own answer only: never the address as typed
            self.presence.show(discord::joining(discord::texts(), entry.and_then(|e| e.info.as_ref())));
            let address = entry.map_or(url.clone(), |e| e.address(&url));
            let server = entry.and_then(|e| e.info.as_ref()).map_or(address.clone(), |i| i.name.clone());
            s.phase = Phase::Starting(tr("Starting", "Starte").into());
            s.log(format!("Play on {server} ({address}) as {name}"));
            (server, address)
        };
        let password = self.settings.passwords.get(&url).cloned();
        let (player, game) = (name.clone(), game_dir.clone());
        let opts = PlayOptions { address, name, relay_port: core::RELAY_PORT, start_game: true, game_dir, password };
        let (tx, mut rx) = mpsc::unbounded_channel::<Report>();
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        let presence = self.presence.clone();
        // reports -> state
        self.rt.spawn(async move {
            let wake = Arc::new(Notify::new());
            let mut following = None;
            while let Some(r) = rx.recv().await {
                let mut s = shared.lock().unwrap();
                match r {
                    Report::Step(step) => match &mut s.phase {
                        Phase::Running { step: st, .. } => *st = step,
                        _ => s.phase = Phase::Starting(step),
                    },
                    Report::Log(l) => s.log(l),
                    Report::Ready { url } => {
                        s.phase = Phase::Running { server: server.clone(), step: String::new(), game: false };
                        if presence.is_available() {
                            let session = discord::follow(presence.clone(), url, game.clone(), player.clone(), wake.clone());
                            following = Some(tokio::spawn(session));
                        }
                    }
                    Report::Relay(ev) => {
                        if let Phase::Running { game, step, .. } = &mut s.phase {
                            match &ev {
                                RelayEvent::Connected(_) => {
                                    *game = true;
                                    *step = tr("The game is connected", "Das Spiel ist verbunden").into();
                                }
                                RelayEvent::Closed(..) => {
                                    *game = false;
                                    *step = tr("Waiting for the game", "Warte auf das Spiel").into();
                                }
                                _ => {}
                            }
                        }
                        if matches!(ev, RelayEvent::Connected(_) | RelayEvent::Closed(..)) {
                            wake.notify_one();
                        }
                        s.log(ev.to_string());
                    }
                }
                ctx.request_repaint();
            }
            // the session is over; wait for the task, or it may still show something
            if let Some(task) = following {
                task.abort();
                let _ = task.await;
            }
            presence.show(discord::idle(discord::texts()));
        });
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let r = core::play(opts, tx, stop_rx).await;
            let mut s = shared.lock().unwrap();
            match r {
                Ok(()) => {
                    s.phase = Phase::Idle;
                    s.log("Stopped.");
                }
                Err(e) => {
                    s.log(format!("Failed: {e}"));
                    s.phase = Phase::Failed(e);
                }
            }
            ctx.request_repaint();
        });
    }

    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
        if let Some(d) = &self.game_dir {
            let _ = core::clear_launch(d);
        }
    }
}

fn server_row(ui: &mut egui::Ui, url: &str, e: &Entry, selected: bool) -> (bool, bool) {
    let (mut clicked, mut remove) = (false, false);
    let mut title = match &e.info {
        Some(i) if !i.name.is_empty() => i.name.clone(),
        _ => e.label.clone(),
    };
    if e.info.as_ref().is_some_and(|i| i.password) {
        title = format!("{title}  {}", egui_phosphor::regular::LOCK_SIMPLE);
    }
    clicked |= ui.selectable_label(selected, RichText::new(title).strong()).on_hover_text(e.found.as_deref().unwrap_or(url)).clicked();
    match (&e.info, &e.error) {
        (Some(i), _) => {
            ui.label(if i.map.is_empty() { "-".to_string() } else { i.map.clone() });
            ui.label(format!("{}/{}", i.players, i.max_players)).on_hover_text(i.player_names.join(", "));
            ui.label(i.world_time.clone().unwrap_or_else(|| "-".into()));
            match (i.free_trains, i.trains) {
                (Some(f), Some(t)) => ui.label(format!("{f} {} {t}", tr("of", "von"))),
                _ => ui.label("-"),
            };
            ui.label(e.ping.map(|p| format!("{p} ms")).unwrap_or_default());
        }
        (None, Some(err)) => {
            ui.colored_label(RED, tr("unreachable", "nicht erreichbar")).on_hover_text(err);
            for _ in 0..4 {
                ui.label("");
            }
        }
        (None, None) => {
            ui.weak(if e.busy { tr("asking...", "frage an...") } else { "" });
            for _ in 0..4 {
                ui.label("");
            }
        }
    }
    if e.saved {
        remove = ui.button(egui_phosphor::regular::TRASH).on_hover_text(tr("Remove from the list", "Aus der Liste entfernen")).clicked();
    } else {
        ui.label("");
    }
    (clicked, remove)
}

impl eframe::App for Launcher {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let phase = self.shared.lock().unwrap().phase.clone();
        let busy = matches!(phase, Phase::Starting(_) | Phase::Running { .. });
        let updating = matches!(self.shared.lock().unwrap().update, Updating::Installing { .. } | Updating::Restart(_));

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("SubwaySim 2 Multiplayer");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.settings.name).desired_width(160.0));
                    if r.lost_focus() {
                        self.settings.name = self.settings.name.trim().chars().take(32).collect();
                        self.settings.save();
                    }
                    ui.label(tr("Your name:", "Dein Name:"));
                });
            });
            ui.add_space(4.0);
            self.update_offer(ui, busy);
        });

        egui::Panel::bottom("bottom").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                match &phase {
                    // why Play stays off
                    Phase::Idle if self.game_dir.is_none() => {
                        ui.colored_label(AMBER, core::no_game_dir());
                    }
                    Phase::Idle => {
                        ui.label(if self.selected.is_some() { tr("Ready.", "Bereit.") } else { tr("Pick a server.", "Wähle einen Server.") });
                    }
                    Phase::Starting(step) => {
                        ui.spinner();
                        ui.label(format!("{step}..."));
                    }
                    Phase::Running { server, step, game } => {
                        // green once the game is connected
                        match game {
                            true => ui.colored_label(GREEN, egui_phosphor::regular::CHECK_CIRCLE),
                            false => ui.colored_label(AMBER, egui_phosphor::regular::HOURGLASS),
                        };
                        ui.label(format!("{server}: {step}"));
                    }
                    Phase::Failed(e) => {
                        ui.colored_label(RED, format!("{}: {e}", tr("Failed", "Fehlgeschlagen")));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let needs_password = self.selected.as_ref().is_some_and(|url| {
                        self.shared.lock().unwrap().servers.get(url).and_then(|e| e.info.as_ref()).is_some_and(|i| i.password)
                    });
                    let mut password_ok = true;
                    if busy {
                        if ui.button(RichText::new(tr("  Stop  ", "  Stopp  ")).size(16.0)).clicked() {
                            self.stop();
                        }
                    } else {
                        if needs_password {
                            password_ok = self
                                .selected
                                .as_ref()
                                .and_then(|u| self.settings.passwords.get(u))
                                .is_some_and(|p| !p.is_empty());
                        }
                        let can = self.selected.is_some()
                            && !updating
                            && self.game_dir.is_some()
                            && !self.settings.name.trim().is_empty()
                            && password_ok;
                        let play = ui
                            .add_enabled(can, egui::Button::new(RichText::new(tr("  Play  ", "  Spielen  ")).size(16.0).strong()))
                            .on_hover_text(tr("Check the mod, start the relay and the game; the game joins from its main menu", "Mod prüfen, Relay und Spiel starten; das Spiel tritt vom Hauptmenü aus bei"));
                        if play.clicked() {
                            self.play();
                        }
                        if needs_password {
                            if let Some(url) = self.selected.clone() {
                                let pw = self.settings.passwords.entry(url).or_default();
                                let r = ui.add(
                                    egui::TextEdit::singleline(pw).password(true).hint_text(tr("password", "Passwort")).desired_width(140.0),
                                );
                                if r.lost_focus() {
                                    self.settings.save();
                                }
                                ui.label(tr("Password:", "Passwort:"));
                            }
                        }
                    }
                });
            });
            ui.add_space(4.0);
            egui::CollapsingHeader::new(tr("Log", "Protokoll")).default_open(false).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(140.0).stick_to_bottom(true).show(ui, |ui| {
                    for line in &self.shared.lock().unwrap().log {
                        ui.monospace(line);
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong(tr("Servers", "Server"));
                let scanning = self.shared.lock().unwrap().scanning;
                if ui.add_enabled(!scanning, egui::Button::new(tr("Refresh", "Aktualisieren"))).clicked() {
                    self.refresh();
                }
                if scanning {
                    ui.spinner();
                    ui.weak(tr("searching the LAN", "suche im LAN"));
                }
            });
            ui.separator();
            let mut clicked = None;
            let mut remove = None;
            egui::ScrollArea::vertical().max_height(ui.available_height() - 40.0).show(ui, |ui| {
                egui::Grid::new("servers").num_columns(7).striped(true).spacing([14.0, 6.0]).show(ui, |ui| {
                    let headers = if german() {
                        ["Server", "Karte", "Spieler", "Weltzeit", "Freie Züge", "Ping", ""]
                    } else {
                        ["Server", "Map", "Players", "World time", "Free trains", "Ping", ""]
                    };
                    for h in headers {
                        ui.weak(h);
                    }
                    ui.end_row();
                    let s = self.shared.lock().unwrap();
                    for (url, e) in &s.servers {
                        let (c, r) = server_row(ui, url, e, self.selected.as_deref() == Some(url));
                        if c {
                            clicked = Some(url.clone());
                        }
                        if r {
                            remove = Some(url.clone());
                        }
                        ui.end_row();
                    }
                    if s.servers.is_empty() {
                        ui.weak(tr("No servers yet: add one below.", "Noch keine Server: füge unten einen hinzu."));
                        ui.end_row();
                    }
                });
            });
            if let Some(url) = clicked {
                if !busy {
                    self.selected = Some(url);
                }
            }
            if let Some(url) = remove {
                if self.selected.as_deref() == Some(url.as_str()) && !busy {
                    self.selected = None;
                }
                self.remove_server(&url);
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(tr("Add server:", "Server hinzufügen:"));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.new_address)
                        .hint_text(tr("my-server.org or 192.168.1.20", "mein-server.de oder 192.168.1.20"))
                        .desired_width(280.0),
                );
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button(tr("Add", "Hinzufügen")).clicked() || enter {
                    self.add_server();
                }
                if self.presence.is_available() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut show = !self.settings.hide_from_discord;
                        let r = ui
                            .checkbox(&mut show, tr("Show on Discord", "Auf Discord anzeigen"))
                            .on_hover_text(tr(
                                "Your Discord profile shows that the launcher is open and, while you play, whether you drive, walk or ride, your line or station, and the server's name and players",
                                "Dein Discord-Profil zeigt, dass der Launcher offen ist, und während du spielst, ob du fährst, läufst oder mitfährst, deine Linie oder deinen Bahnhof sowie Name und Spieler des Servers",
                            ));
                        if r.changed() {
                            self.settings.hide_from_discord = !show;
                            self.settings.save();
                            self.presence.enable(show);
                        }
                    });
                }
            });
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop();
        self.settings.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_addresses() {
        // settings of an older launcher: the password is known by the URL
        let mut s: Settings = serde_json::from_str(
            r#"{"name": "Anna", "servers": ["example.org", "10.0.0.2:5000"], "last": "ws://example.org:47820", "passwords": {"ws://example.org:47820": "right"}}"#,
        )
        .unwrap();
        for address in ["example.org", "ws://example.org:47820", "http://example.org:47820", "example.org"] {
            let url = s.add(address);
            assert_eq!(s.servers, [address, "10.0.0.2:5000"], "the same server, as typed last");
            assert_eq!(s.passwords.get(&url).map(String::as_str), Some("right"));
            assert_eq!(s.last, Some(url));
        }
        s.add("https://example.org/berlin-1");
        assert_eq!(s.servers.len(), 3);
    }

    #[test]
    fn what_to_connect_to() {
        let mut e = Entry { label: "10.0.0.2 (LAN)".into(), lan: true, ..Default::default() };
        assert_eq!(e.address("ws://10.0.0.2:47820"), "ws://10.0.0.2:47820");
        (e.label, e.saved) = ("10.0.0.2".into(), true);
        assert_eq!(e.address("ws://10.0.0.2:47820"), "10.0.0.2");
        e.saved = false; // removed from the list, still on the LAN
        assert_eq!(e.address("ws://10.0.0.2:47820"), "ws://10.0.0.2:47820");
    }
}

/// The upper part of the update dialog: the versions, what is installed, and what is new.
fn update_details(ui: &mut egui::Ui, found: &Update, error: Option<&str>) {
    let title = match error {
        Some(_) if found.missing => tr("Installation failed", "Installation fehlgeschlagen"),
        Some(_) => tr("Update failed", "Update fehlgeschlagen"),
        None if found.missing => mod_missing(),
        None => tr("A new version is ready", "Eine neue Version ist da"),
    };
    ui.label(RichText::new(title).size(21.0).strong());
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        match update::this_release() {
            Some(own) if own != found.version && !found.missing => {
                ui.label(RichText::new(own).weak());
                ui.label(RichText::new(egui_phosphor::regular::ARROW_RIGHT).weak());
                ui.label(RichText::new(&found.version).weak());
            }
            _ => {
                ui.label(RichText::new(format!("Version {}", found.version)).weak());
            }
        }
        ui.label(RichText::new("\u{00B7}").weak());
        ui.label(RichText::new(found.what()).weak());
    });
    if let Some(e) = error {
        ui.add_space(10.0);
        ui.colored_label(RED, e);
        return;
    }
    if found.notes.is_empty() {
        return;
    }
    ui.add_space(14.0);
    ui.label(RichText::new(tr("What's new", "Was ist neu")).strong());
    ui.add_space(4.0);
    egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(8).inner_margin(12).show(ui, |ui| {
        egui::ScrollArea::vertical().max_height(180.0).auto_shrink([false, true]).show(ui, |ui| {
            for note in &found.notes {
                match note {
                    Note::Heading(text) => {
                        ui.add_space(4.0);
                        ui.label(RichText::new(text).strong());
                    }
                    Note::Point(text) => {
                        ui.horizontal_top(|ui| {
                            ui.label("\u{2022}");
                            ui.add(egui::Label::new(text).wrap());
                        });
                    }
                    Note::Text(text) => {
                        ui.label(text);
                    }
                }
            }
        });
    });
}

fn mod_missing() -> &'static str {
    tr("The mod is not installed", "Die Mod ist nicht installiert")
}

/// The dialog while an update is downloaded and installed.
fn update_running(ui: &mut egui::Ui, version: &str, restarts: bool, missing: bool) {
    ui.vertical_centered(|ui| {
        ui.add_space(10.0);
        ui.add(egui::Spinner::new().size(40.0).color(ACCENT));
        ui.add_space(16.0);
        let doing = if missing { tr("Installing version", "Installiere Version") } else { tr("Updating to", "Aktualisiere auf") };
        let title = format!("{doing} {version}");
        ui.label(RichText::new(title).size(19.0).strong());
        ui.add_space(4.0);
        let hint = if restarts {
            tr("The launcher restarts by itself.", "Der Launcher startet von selbst neu.")
        } else {
            tr("This only takes a moment.", "Das dauert nur einen Moment.")
        };
        ui.label(RichText::new(hint).weak());
        ui.add_space(10.0);
    });
}

/// The Phosphor icons (MIT), built in: egui's own fonts lack arrows and such.
pub fn add_icon_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
}
