//! Updates of the launcher and the mod's pak, from the latest GitHub release.
//!
//! A release is a tag `v<version>` with the launchers (built by the release workflow) and
//! the mod's pak (built by hand and attached before the release is published). Nothing is
//! installed that doesn't have the SHA-256 GitHub gives for it, and no launcher without a
//! signature to trust (signature.rs). A release still being put
//! together is a draft, which `releases/latest` doesn't show.

use std::cmp::Ordering;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use mp_proto::{mods, version};
use serde::Deserialize;

use crate::core;
use crate::lang::tr;
use crate::signature;

const LATEST: &str = "https://api.github.com/repos/SubwaySim2-MP/subwaysim2-multiplayer/releases/latest";
const LAUNCHER_ASSET: &str = if cfg!(windows) { "mp-launcher.exe" } else { "mp-launcher-linux-x86_64" };
/// A Linux launcher's signature is a file of its own; Windows' is inside the .exe.
const SIGNATURE_ASSET: Option<&str> = if cfg!(windows) { None } else { Some("mp-launcher-linux-x86_64.sig") };
/// No download of ours is near this.
const MAX_SIZE: u64 = 512 * 1024 * 1024;

/// The release this launcher was built for. None for a build of one's own, which never
/// replaces itself.
pub fn this_release() -> Option<&'static str> {
    option_env!("MP_RELEASE").filter(|v| version::is_version(v))
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// "sha256:<hex>"
    #[serde(default)]
    pub digest: Option<String>,
    pub browser_download_url: String,
}

impl Asset {
    fn sha256(&self) -> Option<String> {
        let hex = self.digest.as_deref()?.strip_prefix("sha256:")?;
        (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Release {
    pub tag_name: String,
    pub assets: Vec<Asset>,
    /// the release's description, Markdown
    pub body: Option<String>,
    /// its page on GitHub
    pub html_url: Option<String>,
}

/// A line of the release's description, as the launcher shows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    Heading(String),
    Point(String),
    Text(String),
}

/// No dialog needs more; the release's page has everything.
const MAX_NOTES: usize = 40;

/// The little Markdown that a short changelog has: headings, lists and text. Comments, the
/// link GitHub generates ("Full Changelog") and the marks for bold and code are left out.
///
/// A description in two languages has the headings "English" and "Deutsch": only the part of
/// the launcher's language is shown (what is above the first of them is for both). Without
/// these headings, all of it is.
pub fn notes(body: &str, german: bool) -> Vec<Note> {
    let mut text = body.to_string();
    while let Some(start) = text.find("<!--") {
        let end = text[start..].find("-->").map_or(text.len(), |i| start + i + 3);
        text.replace_range(start..end, "");
    }
    let (wanted, other) = if german { ("deutsch", "english") } else { ("english", "deutsch") };
    // a description that lacks the wanted language shows the one it has
    let language = |l: &str| l.starts_with('#').then(|| l.trim_start_matches('#').trim().to_lowercase());
    let has_wanted = text.lines().any(|l| language(l.trim()).as_deref() == Some(wanted));
    let skipped = if has_wanted { other } else { wanted };
    let mut shown = true;
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim().replace("**", "").replace('`', "");
        if let Some(name) = language(&l).filter(|n| n == wanted || n == other) {
            shown = name != skipped;
            continue;
        }
        if !shown || l.is_empty() || l.starts_with("Full Changelog") {
            continue;
        }
        out.push(match l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            Some(point) => Note::Point(point.trim().into()),
            None if l.starts_with('#') => Note::Heading(l.trim_start_matches('#').trim().into()),
            None => Note::Text(l),
        });
    }
    out.truncate(MAX_NOTES);
    out
}

/// What of a release is not installed here.
#[derive(Debug, Clone, Default)]
pub struct Update {
    pub version: String,
    pub notes: Vec<Note>,
    /// the release's page
    pub page: Option<String>,
    pub launcher: Option<Asset>,
    /// of the launcher, where that is a file of its own
    pub signature: Option<Asset>,
    pub pak: Option<Asset>,
    /// no update, but the mod isn't installed at all
    pub missing: bool,
}

impl Update {
    pub fn is_empty(&self) -> bool {
        self.launcher.is_none() && self.pak.is_none()
    }

    /// "launcher, mod"
    pub fn what(&self) -> String {
        let parts = [self.launcher.is_some().then(|| "Launcher"), self.pak.is_some().then(|| tr("mod", "Mod"))];
        parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
    }
}

/// `own`: `this_release()`. `pak_sum`: the checksum of the installed pak, None without one.
/// `loose`: the mod is there as a folder of scripts (development), which a pak would not replace.
pub fn plan(release: &Release, own: Option<&str>, pak_sum: Option<&str>, loose: bool) -> Update {
    let version = release.tag_name.trim_start_matches('v').to_string();
    let order = own.and_then(|own| version::compare(&version, own));
    let usable = |a: &&Asset| a.sha256().is_some() && a.size <= MAX_SIZE;
    let find = |name: &str| release.assets.iter().filter(usable).find(|a| a.name == name).cloned();
    let signature = SIGNATURE_ASSET.and_then(find);
    // without its signature a launcher could not be installed: don't offer it
    let launcher = (order == Some(Ordering::Greater) && signature.is_some() == SIGNATURE_ASSET.is_some())
        .then(|| find(LAUNCHER_ASSET))
        .flatten();
    let signature = signature.filter(|_| launcher.is_some());
    // never the pak of a release older than this launcher
    let pak = (order != Some(Ordering::Less) && !(loose && pak_sum.is_none()))
        .then(|| release.assets.iter().filter(usable).find(|a| mods::mod_of_pak(&a.name) == Some(core::MOD_NAME)))
        .flatten()
        .filter(|a| a.sha256().as_deref() != pak_sum)
        .cloned();
    let notes = notes(release.body.as_deref().unwrap_or(""), crate::lang::german());
    // only a page of GitHub is opened in the browser
    let page = release.html_url.clone().filter(|u| u.starts_with("https://github.com/"));
    let missing = launcher.is_none() && pak.is_some() && pak_sum.is_none();
    Update { version, notes, page, launcher, signature, pak, missing }
}

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(600)))
        .user_agent("mp-launcher")
        .build()
        .into()
}

/// The latest published release; None before there is one. MP_UPDATE_URL overrides the
/// address, for tests.
fn latest() -> Result<Option<Release>, String> {
    let url = std::env::var("MP_UPDATE_URL").unwrap_or_else(|_| LATEST.into());
    match agent().get(&url).header("Accept", "application/vnd.github+json").call() {
        Ok(mut answer) => {
            let text = answer.body_mut().read_to_string().map_err(|e| e.to_string())?;
            serde_json::from_str(&text).map(Some).map_err(|e| format!("release list: {e}"))
        }
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Ask GitHub and compare with what is installed. Blocks.
pub fn check(game_dir: &Path) -> Result<Update, String> {
    let Some(release) = latest()? else { return Ok(Update::default()) };
    let sum = match core::installed_pak(game_dir) {
        Some(pak) => Some(mods::checksum(&pak)?),
        None => None,
    };
    let loose = mods::is_loose(&game_dir.join("Mods"), core::MOD_NAME);
    Ok(plan(&release, this_release(), sum.as_deref(), loose))
}

/// Download to `to`, which is only left behind if it is what the release says.
fn download(asset: &Asset, to: &Path) -> Result<(), String> {
    let wanted = asset.sha256().ok_or("no checksum")?;
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", asset.name);
    let run = || -> Result<(), String> {
        let answer = agent().get(&asset.browser_download_url).call().map_err(|e| failed(&e))?;
        let mut from = answer.into_body().into_reader().take(asset.size + 1);
        let mut file = File::create(to).map_err(|e| failed(&e))?;
        std::io::copy(&mut from, &mut file).map_err(|e| failed(&e))?;
        file.flush().map_err(|e| failed(&e))?;
        drop(file);
        if mods::checksum(to)? != wanted {
            return Err(failed(&tr("the download is damaged", "der Download ist beschädigt")));
        }
        Ok(())
    };
    run().inspect_err(|_| {
        let _ = std::fs::remove_file(to);
    })
}

/// Put the release's pak into the Mods folder, over the one that is there.
fn install_pak(asset: &Asset, game_dir: &Path) -> Result<PathBuf, String> {
    if core::game_running() {
        return Err(tr("Close the game first: it is using the mod.", "Beende zuerst das Spiel: es benutzt die Mod.").into());
    }
    let mods_dir = game_dir.join("Mods");
    std::fs::create_dir_all(&mods_dir).map_err(|e| format!("{}: {e}", mods_dir.display()))?;
    // the name is one `plan` took for our pak: no path in it
    let target = core::installed_pak(game_dir).unwrap_or_else(|| mods_dir.join(&asset.name));
    let part = mods_dir.join(format!("{}.part", asset.name));
    download(asset, &part)?;
    std::fs::rename(&part, &target).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("{}: {e}", target.display())
    })?;
    Ok(target)
}

fn beside(exe: &Path, ending: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(ending);
    exe.with_file_name(name)
}

/// The new launcher, downloaded beside `exe` and only left there if `verify` takes it.
fn fetch_launcher(asset: &Asset, exe: &Path, verify: fn(&Path) -> Result<(), String>) -> Result<PathBuf, String> {
    let new = beside(exe, ".new");
    download(asset, &new)?;
    verify(&new).inspect_err(|_| {
        let _ = std::fs::remove_file(&new);
    })?;
    Ok(new)
}

/// Put `new` in the place of `exe`, which may be running: Windows lets it be renamed, not
/// overwritten.
fn replace(exe: &Path, new: &Path) -> Result<(), String> {
    let old = beside(exe, ".old");
    let failed = |e: std::io::Error| format!("{}: {e}", exe.display());
    // a download can't be started on Linux until it is marked as a program
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(new, std::fs::Permissions::from_mode(0o755)).map_err(failed)?;
    }
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(failed)?;
    std::fs::rename(new, exe).map_err(|e| {
        let _ = std::fs::rename(&old, exe);
        failed(e)
    })
}

/// What the launcher before this one left behind.
pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        for ending in [".old", ".new", ".new.sig"] {
            let _ = std::fs::remove_file(beside(&exe, ending));
        }
    }
}

/// Install all of `update`. Returns the launcher to start in place of this one, if that was
/// replaced. Blocks.
pub fn install(update: &Update, game_dir: &Path) -> Result<Option<PathBuf>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // the launcher is fetched and checked before anything changes: a release with one that
    // isn't ours installs nothing
    let new = match &update.launcher {
        Some(launcher) => {
            let detached = beside(&exe, ".new.sig");
            if let Some(signature) = &update.signature {
                download(signature, &detached)?;
            }
            let new = fetch_launcher(launcher, &exe, signature::verify);
            let _ = std::fs::remove_file(&detached);
            Some(new?)
        }
        None => None,
    };
    // the pak before the launcher: a launcher that is replaced starts anew and asks again
    if let Some(pak) = &update.pak {
        install_pak(pak, game_dir).inspect_err(|_| {
            if let Some(new) = &new {
                let _ = std::fs::remove_file(new);
            }
        })?;
    }
    let Some(new) = new else { return Ok(None) };
    replace(&exe, &new)?;
    Ok(Some(exe))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const SUM: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"; // "hello"

    fn asset(name: &str, sum: Option<&str>, url: &str) -> Asset {
        Asset { name: name.into(), size: 5, digest: sum.map(|s| format!("sha256:{s}")), browser_download_url: url.into() }
    }

    fn release(tag: &str, assets: &[&str]) -> Release {
        Release { tag_name: tag.into(), assets: assets.iter().map(|n| asset(n, Some(SUM), "")).collect(), ..Release::default() }
    }

    #[test]
    fn what_to_update() {
        let mut assets = vec![LAUNCHER_ASSET, "SWS2_Multiplayer_v1.pak", "server.zip"];
        assets.extend(SIGNATURE_ASSET);
        let both = release("v0.9.40", &assets);
        let up = |own, sum, loose| plan(&both, own, sum, loose);
        let u = up(Some("0.9.39"), Some("old"), false);
        assert!(u.launcher.is_some() && u.pak.is_some() && u.version == "0.9.40");
        assert!(up(Some("0.9.40"), Some(SUM), false).is_empty(), "all there");
        let u = up(Some("0.9.40"), None, false);
        assert!(u.launcher.is_none() && u.pak.is_some() && u.missing, "the mod is missing");
        assert!(!up(Some("0.9.40"), Some("old"), false).missing && !up(Some("0.9.39"), None, false).missing);
        assert!(up(Some("0.9.41"), Some("old"), false).is_empty(), "never back");
        let u = up(None, Some("old"), false);
        assert!(u.launcher.is_none() && u.pak.is_some(), "an own build stays");
        assert!(up(Some("0.9.40"), None, true).is_empty(), "loose scripts");
        let alone = release("v0.9.40", &[LAUNCHER_ASSET]);
        assert!(plan(&alone, Some("0.9.39"), Some("old"), false).pak.is_none(), "no pak yet");
        assert_eq!(plan(&alone, Some("0.9.39"), None, false).launcher.is_some(), SIGNATURE_ASSET.is_none(), "Linux needs the .sig");
        let unchecked = Release { tag_name: "v1.0".into(), assets: vec![asset(LAUNCHER_ASSET, None, "")], ..Release::default() };
        assert!(plan(&unchecked, Some("0.9.0"), None, false).is_empty(), "nothing without a checksum");
    }

    #[test]
    fn short_changelog() {
        let body = "<!-- generated -->\r\n## New\r\n\r\n- **Night** trains\r\n* `x`\r\nJust text\r\n\r\n**Full Changelog**: https://github.com/a/b";
        let want = [Note::Heading("New".into()), Note::Point("Night trains".into()), Note::Point("x".into()), Note::Text("Just text".into())];
        assert_eq!(notes(body, false), want);
        assert_eq!(notes(body, true), want, "no languages: all of it");
        assert!(notes("<!-- never closed", false).is_empty());
        assert_eq!(notes(&"- a\n".repeat(100), false).len(), MAX_NOTES);
        let both = "both\n# English\n- night\n# Deutsch\n- Nacht\n**Full Changelog**: x";
        let text = |t: &str| Note::Text(t.into());
        assert_eq!(notes(both, false), [text("both"), Note::Point("night".into())]);
        assert_eq!(notes(both, true), [text("both"), Note::Point("Nacht".into())]);
        assert_eq!(notes("## English\nonly", true), [text("only")], "what there is");
    }

    /// An address that answers each request with `body`.
    fn serve(body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let _ = stream.read(&mut request);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        url
    }

    #[test]
    fn installs_only_what_the_release_says() {
        let dir = std::env::temp_dir().join(format!("mp-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("mp-launcher.exe");
        std::fs::write(&exe, "before").unwrap();

        let ours: fn(&Path) -> Result<(), String> = |_| Ok(());
        let not_ours: fn(&Path) -> Result<(), String> = |_| Err("not ours".into());
        for (answer, verify) in [("hellO", ours), ("hello and more", ours), ("hello", not_ours)] {
            assert!(fetch_launcher(&asset("mp-launcher.exe", Some(SUM), &serve(answer)), &exe, verify).is_err());
            assert_eq!(std::fs::read_to_string(&exe).unwrap(), "before");
            assert!(!beside(&exe, ".new").exists());
        }
        let new = fetch_launcher(&asset("mp-launcher.exe", Some(SUM), &serve("hello")), &exe, ours).unwrap();
        replace(&exe, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "hello");
        assert_eq!(std::fs::read_to_string(beside(&exe, ".old")).unwrap(), "before");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
