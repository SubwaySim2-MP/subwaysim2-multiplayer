//! Against players who disturb others: bans, limits on how much one connection may send, and
//! a pause for players who keep leaving trains standing. The server decides what to do with it.
//!
//! There are no accounts: a player is known by the address only. Bans live in memory, a
//! restart of the server ends them.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a ban lasts when the console doesn't say.
pub const BAN_DEFAULT: Duration = Duration::from_secs(24 * 3600);
const BAN_MAX: Duration = Duration::from_secs(365 * 24 * 3600);

/// Trains taken from one player within STRIKE_TIME until it has to wait STRIKE_PAUSE for the
/// next one.
pub const STRIKES: usize = 3;
pub const STRIKE_TIME: Duration = Duration::from_secs(30 * 60);
pub const STRIKE_PAUSE: Duration = Duration::from_secs(10 * 60);

/// Offences when driving (speeding, red signals, the wrong cab) within STRIKE_TIME until a player
/// is removed, and how long they can't join then.
pub const DRIVING_OFFENCES: usize = 3;
pub const KICK_PAUSE: Duration = Duration::from_secs(10 * 60);

/// Wrong passwords from one address until it has to wait AUTH_LOCK.
const AUTH_MAX_FAILURES: u32 = 5;
const AUTH_LOCK: Duration = Duration::from_secs(60);

/// Senders turned away that are logged within REFUSED_TIME: anyone can send with ever new addresses.
const REFUSED_LOGGED: usize = 20;
const REFUSED_TIME: Duration = Duration::from_secs(3600);

/// What a host can change in the config file about players who disturb others (the rest is in
/// `Traffic`). The limits that keep the server itself alive are fixed.
#[derive(Debug, Clone)]
pub struct Rules {
    /// players from one address (0: any number; local addresses always)
    pub max_players_per_address: usize,
    /// s without any input until a player is removed (0: never)
    pub afk_kick: f64,
    /// trains a player may hold up within STRIKE_TIME until they have to wait (0: any number)
    pub strikes: usize,
    /// how long they wait then
    pub strike_pause: Duration,
    /// offences when driving within STRIKE_TIME until a player is removed (0: none count)
    pub driving_offences: usize,
    /// how long they can't join then
    pub kick_pause: Duration,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            max_players_per_address: 4,
            afk_kick: 20.0 * 60.0,
            strikes: STRIKES,
            strike_pause: STRIKE_PAUSE,
            driving_offences: DRIVING_OFFENCES,
            kick_pause: KICK_PAUSE,
        }
    }
}

/// Something that may happen `burst` times at once and `rate` times a second in the long run.
#[derive(Debug, Clone)]
pub struct Bucket {
    rate: f64,
    burst: f64,
    left: f64,
    last: Instant,
}

impl Bucket {
    pub fn new(rate: f64, burst: f64) -> Self {
        Self { rate, burst, left: burst, last: Instant::now() }
    }

    /// May it happen (again) now?
    pub fn take(&mut self) -> bool {
        self.take_at(Instant::now())
    }

    /// The same for something that counts `n` times (bytes); more than `burst` never fits.
    pub fn take_many(&mut self, n: f64) -> bool {
        self.take_many_at(n, Instant::now())
    }

    fn take_at(&mut self, now: Instant) -> bool {
        self.take_many_at(1.0, now)
    }

    pub(crate) fn take_many_at(&mut self, n: f64, now: Instant) -> bool {
        let passed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = self.last.max(now);
        self.left = (self.left + passed * self.rate).min(self.burst);
        if self.left < n {
            return false;
        }
        self.left -= n;
        true
    }
}

/// What stands for one player's connection in bans and limits: the address, of IPv6 the network
/// (a home gets a whole /64 and changes the address in it all the time).
pub fn address_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

/// An address that says nothing about who it is: this PC, the LAN, or a proxy (docker's, or a
/// web server's that isn't in `trusted_proxies`) that all players may come through.
pub fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified(),
        IpAddr::V6(a) => a.is_loopback() || a.is_unspecified() || (a.segments()[0] & 0xfe00) == 0xfc00 || (a.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// "30m", "2h", "7d"; None if it is no duration.
pub fn parse_duration(text: &str) -> Option<Duration> {
    let unit = match text.chars().last()? {
        'm' => 60,
        'h' => 3600,
        'd' => 24 * 3600,
        _ => return None,
    };
    let n: u64 = text[..text.len() - 1].parse().ok().filter(|&n| n > 0)?;
    Some(Duration::from_secs(n.saturating_mul(unit)).min(BAN_MAX))
}

/// "45 min", "3 h", "2 days": rounded up, for a player who has to wait.
pub fn describe_duration(d: Duration) -> String {
    let minutes = d.as_secs().div_ceil(60).max(1);
    match minutes {
        0..=119 => format!("{minutes} min"),
        120..=2879 => format!("{} h", minutes.div_ceil(60)),
        _ => format!("{} days", minutes.div_ceil(24 * 60)),
    }
}

/// The first word of a console line, or what is in quotes (names may have spaces), and the rest.
pub fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim();
    if let Some((word, rest)) = text.strip_prefix('"').and_then(|t| t.split_once('"')) {
        return (word, rest.trim());
    }
    text.split_once(char::is_whitespace).map_or((text, ""), |(word, rest)| (word, rest.trim()))
}

#[derive(Debug, Clone)]
struct Ban {
    /// by `address_key`; None: by the key only (a local address says nothing)
    ip: Option<IpAddr>,
    /// the player's saved key; None: a ban of an address
    key: Option<String>,
    until: Instant,
    /// who it was meant for
    name: String,
    reason: String,
}

/// A ban keeps out who has the address or the key: a new name, or one of the two new, doesn't
/// help.
#[derive(Default)]
pub struct Bans {
    bans: Vec<Ban>,
}

impl Bans {
    pub fn add(&mut self, ip: Option<IpAddr>, key: Option<&str>, duration: Duration, name: &str, reason: &str) {
        let until = Instant::now() + duration.min(BAN_MAX);
        let (ip, key) = (ip.map(address_key), key.map(str::to_string));
        self.bans.retain(|b| b.ip != ip || b.key != key); // the same again: the new time counts
        self.bans.push(Ban { ip, key, until, name: name.into(), reason: reason.into() });
    }

    /// Lifts the bans of an address, or of the player with that name. False: there were none.
    pub fn remove(&mut self, who: &str) -> bool {
        self.expire(Instant::now());
        let before = self.bans.len();
        match who.parse::<IpAddr>() {
            Ok(ip) => self.bans.retain(|b| b.ip != Some(address_key(ip))),
            Err(_) => self.bans.retain(|b| b.name.to_lowercase() != who.to_lowercase()),
        }
        self.bans.len() < before
    }

    /// What a banned player is told, None: not banned.
    pub fn check(&mut self, ip: Option<IpAddr>, key: Option<&str>) -> Option<String> {
        let now = Instant::now();
        self.expire(now);
        let ip = ip.map(address_key);
        let hits = |b: &&Ban| (ip.is_some() && b.ip == ip) || (key.is_some() && b.key.as_deref() == key);
        self.bans.iter().filter(hits).max_by_key(|b| b.until).map(|b| {
            let reason = if b.reason.is_empty() { String::new() } else { format!(": {}", b.reason) };
            format!("You are banned from this server for another {}{reason}", describe_duration(b.until - now))
        })
    }

    pub fn list(&mut self) -> Vec<String> {
        let now = Instant::now();
        self.expire(now);
        let mut lines: Vec<String> = self
            .bans
            .iter()
            .map(|b| {
                let ip = b.ip.map_or("-".to_string(), |ip| ip.to_string());
                format!("  {ip}  {}  another {}  {}", b.name, describe_duration(b.until - now), b.reason).trim_end().to_string()
            })
            .collect();
        lines.sort();
        lines
    }

    fn expire(&mut self, now: Instant) {
        self.bans.retain(|b| b.until > now);
    }
}

/// Who may not take over a train for now, by the player's `key`.
pub struct Strikes {
    /// this many are once too often, 0: never
    max: usize,
    pause: Duration,
    given: HashMap<String, Vec<Instant>>,
    paused: HashMap<String, Pause>,
}

/// How long a player may not take over a train.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wait {
    pub left: Duration,
    /// the host took a train back (console `takeback`), not only too many strikes
    pub by_host: bool,
}

#[derive(Debug, Clone, Copy)]
struct Pause {
    until: Instant,
    by_host: bool,
}

impl Strikes {
    pub fn new(max: usize, pause: Duration) -> Self {
        Self { max: if pause.is_zero() { 0 } else { max }, pause, given: HashMap::new(), paused: HashMap::new() }
    }

    /// A train stood too long because of this player. True: that was once too often.
    pub fn add(&mut self, key: &str) -> bool {
        self.add_at(key, Instant::now())
    }

    fn add_at(&mut self, key: &str, now: Instant) -> bool {
        if self.max == 0 {
            return false;
        }
        self.given.retain(|_, v| {
            v.retain(|&t| now.saturating_duration_since(t) < STRIKE_TIME);
            !v.is_empty()
        });
        let given = self.given.entry(key.to_string()).or_default();
        given.push(now);
        if given.len() < self.max {
            return false;
        }
        self.given.remove(key);
        self.hold(key, now, self.pause, false);
        true
    }

    /// How many count at the moment.
    pub fn count(&self, key: &str) -> usize {
        self.given.get(key).map_or(0, Vec::len)
    }

    /// The host's pause (console `takeback`), whatever the strikes; `duration` None: as long
    /// as after too many strikes. Never ends one that runs longer. Returns how long the
    /// player has to wait now, None: not at all.
    pub fn block(&mut self, key: &str, duration: Option<Duration>) -> Option<Duration> {
        self.block_at(key, duration, Instant::now())
    }

    fn block_at(&mut self, key: &str, duration: Option<Duration>, now: Instant) -> Option<Duration> {
        let duration = duration.unwrap_or(self.pause);
        if !duration.is_zero() {
            self.hold(key, now, duration, true);
        }
        self.paused_at(key, now).map(|w| w.left)
    }

    fn hold(&mut self, key: &str, now: Instant, duration: Duration, by_host: bool) {
        self.paused.retain(|_, p| p.until > now);
        let pause = self.paused.entry(key.to_string()).or_insert(Pause { until: now, by_host: false });
        pause.until = pause.until.max(now + duration);
        pause.by_host |= by_host;
    }

    /// How long the player still has to wait.
    pub fn paused(&mut self, key: &str) -> Option<Wait> {
        self.paused_at(key, Instant::now())
    }

    fn paused_at(&mut self, key: &str, now: Instant) -> Option<Wait> {
        self.paused.retain(|_, p| p.until > now);
        self.paused.get(key).map(|p| Wait { left: p.until - now, by_host: p.by_host })
    }
}

/// Who has to wait after too many wrong passwords, by `address_key`.
#[derive(Default)]
pub struct PasswordLock {
    /// how many in a row, and when the last one was
    failures: HashMap<IpAddr, (u32, Instant)>,
}

impl PasswordLock {
    pub fn is_locked(&self, ip: IpAddr) -> bool {
        self.is_locked_at(ip, Instant::now())
    }

    fn is_locked_at(&self, ip: IpAddr, now: Instant) -> bool {
        self.failures.get(&address_key(ip)).is_some_and(|&(n, last)| n >= AUTH_MAX_FAILURES && now.saturating_duration_since(last) < AUTH_LOCK)
    }

    /// A wrong password: how many in a row that makes.
    pub fn failed(&mut self, ip: IpAddr) -> u32 {
        self.failed_at(ip, Instant::now())
    }

    fn failed_at(&mut self, ip: IpAddr, now: Instant) -> u32 {
        self.failures.retain(|_, &mut (_, last)| now.saturating_duration_since(last) < AUTH_LOCK);
        let (n, last) = self.failures.entry(address_key(ip)).or_insert((0, now));
        (*n, *last) = (*n + 1, now);
        *n
    }

    pub fn logged_in(&mut self, ip: IpAddr) {
        self.failures.remove(&address_key(ip));
    }
}

/// UDP senders turned away, by `address_key`: which of them the log still names.
#[derive(Default)]
pub struct RefusedSenders {
    logged: HashSet<IpAddr>,
    /// when the first of them came
    since: Option<Instant>,
}

impl RefusedSenders {
    /// Should the log name this one? Then with how many more it will name for now.
    pub fn refuse(&mut self, ip: IpAddr) -> Option<usize> {
        self.refuse_at(ip, Instant::now())
    }

    fn refuse_at(&mut self, ip: IpAddr, now: Instant) -> Option<usize> {
        if self.since.is_none_or(|t| now.saturating_duration_since(t) >= REFUSED_TIME) {
            self.logged.clear();
            self.since = Some(now);
        }
        let new = self.logged.len() < REFUSED_LOGGED && self.logged.insert(address_key(ip));
        new.then(|| REFUSED_LOGGED - self.logged.len())
    }
}

/// Open connections by address.
#[derive(Clone, Default)]
pub struct Connections {
    open: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

/// One of them, until it is dropped.
pub struct OpenConnection {
    open: Arc<Mutex<HashMap<IpAddr, usize>>>,
    ip: IpAddr,
}

impl Connections {
    /// None: this address has `max` open already. Local addresses may have any number.
    pub fn open(&self, ip: IpAddr, max: usize) -> Option<OpenConnection> {
        let local = is_local(ip);
        let ip = address_key(ip);
        let mut open = self.open.lock().unwrap();
        let n = open.entry(ip).or_insert(0);
        if *n >= max && !local {
            return None;
        }
        *n += 1;
        Some(OpenConnection { open: self.open.clone(), ip })
    }
}

impl Drop for OpenConnection {
    fn drop(&mut self) {
        let mut open = self.open.lock().unwrap();
        if let Some(n) = open.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.ip);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn buckets() {
        let start = Instant::now();
        let mut b = Bucket::new(2.0, 3.0);
        assert_eq!((0..5).filter(|_| b.take_at(start)).count(), 3, "the burst");
        assert!(!b.take_at(start + Duration::from_millis(400)));
        assert!(b.take_at(start + Duration::from_millis(600)), "one more after half a second");
        assert_eq!((0..9).filter(|_| b.take_at(start + Duration::from_secs(60))).count(), 3, "never more than the burst");
    }

    #[test]
    fn addresses() {
        assert_eq!(address_key(ip("::ffff:203.0.113.7")), ip("203.0.113.7"));
        assert_eq!(address_key(ip("2001:db8:1:2:aaaa::1")), address_key(ip("2001:db8:1:2:bbbb::9")));
        assert_ne!(address_key(ip("2001:db8:1:2::1")), address_key(ip("2001:db8:1:3::1")));
        for local in ["127.0.0.1", "192.168.1.5", "172.18.0.1", "::1", "fd00::1", "fe80::1", "::ffff:10.0.0.1"] {
            assert!(is_local(ip(local)), "{local}");
        }
        assert!(!is_local(ip("203.0.113.7")) && !is_local(ip("2001:db8::1")));
    }

    #[test]
    fn console_words() {
        assert_eq!(split_word("3 2h too loud"), ("3", "2h too loud"));
        assert_eq!(split_word("\"Carl C\"  7d"), ("Carl C", "7d"));
        assert_eq!(split_word("Anna"), ("Anna", ""));
        assert_eq!(split_word("\"open"), ("\"open", ""));
        assert_eq!(parse_duration("30m"), Some(Duration::from_secs(1800)));
        assert_eq!(parse_duration("7d"), Some(Duration::from_secs(7 * 86400)));
        assert_eq!(parse_duration("99999999999999999d"), Some(BAN_MAX));
        for bad in ["", "0m", "m", "5", "-1h", "über", "2ü"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
        assert_eq!(describe_duration(Duration::from_secs(61)), "2 min");
        assert_eq!(describe_duration(Duration::from_secs(24 * 3600 - 1)), "24 h");
        assert_eq!(describe_duration(Duration::from_secs(7 * 86400)), "7 days");
    }

    #[test]
    fn bans_by_address() {
        let mut b = Bans::default();
        b.add(Some(ip("203.0.113.7")), None, Duration::from_secs(3600), "Carl", "blocks the line");
        assert_eq!(
            b.check(Some(ip("::ffff:203.0.113.7")), None).as_deref(),
            Some("You are banned from this server for another 60 min: blocks the line")
        );
        assert!(b.check(Some(ip("203.0.113.8")), Some("k")).is_none() && b.check(None, None).is_none());
        assert!(b.list().len() == 1 && b.list()[0].contains("Carl"));
        assert!(b.remove("203.0.113.7") && !b.remove("203.0.113.7"));
        b.add(Some(ip("203.0.113.9")), None, Duration::ZERO, "Dora", "");
        assert!(b.check(Some(ip("203.0.113.9")), None).is_none() && b.list().is_empty(), "over");
    }

    #[test]
    fn bans_by_key() {
        let hour = Duration::from_secs(3600);
        let mut b = Bans::default();
        b.add(Some(ip("203.0.113.7")), Some("abc"), hour, "Carl", "");
        assert!(b.check(Some(ip("203.0.113.8")), Some("abc")).is_some(), "a new address doesn't help");
        assert!(b.check(Some(ip("203.0.113.7")), Some("new")).is_some(), "nor a new key");
        assert!(b.check(Some(ip("203.0.113.8")), Some("new")).is_none());
        b.add(None, Some("lan"), hour, "Dora", "");
        assert!(b.check(None, Some("lan")).is_some() && b.check(None, Some("other")).is_none(), "by the key alone");
        assert!(b.check(Some(ip("192.168.0.2")), None).is_none() && b.list().iter().any(|l| l.starts_with("  -  Dora")));
        assert!(b.remove("dora") && b.check(None, Some("lan")).is_none(), "lifted by name");
        assert!(b.remove("Carl") && b.list().is_empty());
        // the longest one counts
        b.add(None, Some("abc"), 2 * hour, "Carl", "long");
        b.add(Some(ip("203.0.113.7")), None, hour, "-", "short");
        assert!(b.check(Some(ip("203.0.113.7")), Some("abc")).unwrap().ends_with("long"));
    }

    #[test]
    fn strikes_and_pause() {
        let start = Instant::now();
        let at = |min: u64| start + Duration::from_secs(min * 60);
        let mut s = Strikes::new(STRIKES, STRIKE_PAUSE);
        assert!(!s.add_at("a", at(0)) && !s.add_at("a", at(20)) && !s.add_at("b", at(20)));
        assert_eq!((s.count("a"), s.count("c")), (2, 0));
        assert!(!s.add_at("a", at(31)), "the first one is too long ago");
        assert!(s.add_at("a", at(32)));
        assert_eq!(s.paused_at("a", at(33)), Some(Wait { left: STRIKE_PAUSE - Duration::from_secs(60), by_host: false }));
        assert_eq!(s.paused_at("b", at(33)), None);
        assert_eq!(s.paused_at("a", at(43)), None);
        assert!(!s.add_at("a", at(44)), "counts from the start again");
        let mut s = Strikes::new(1, Duration::from_secs(120));
        assert!(s.add_at("a", at(0)), "the first one already");
        assert_eq!((s.paused_at("a", at(1)).map(|w| w.left), s.paused_at("a", at(2))), (Some(Duration::from_secs(60)), None));
        for mut off in [Strikes::new(0, STRIKE_PAUSE), Strikes::new(3, Duration::ZERO)] {
            assert!((0..9).all(|_| !off.add_at("a", at(0))) && off.paused_at("a", at(0)).is_none(), "switched off");
        }
    }

    #[test]
    fn the_host_pauses_a_player() {
        let start = Instant::now();
        let at = |min: u64| start + Duration::from_secs(min * 60);
        let min = |m: u64| Duration::from_secs(m * 60);
        let by_host = |m: u64| Some(Wait { left: min(m), by_host: true });
        // strikes switched off: the host's pause works all the same
        let mut s = Strikes::new(0, STRIKE_PAUSE);
        assert_eq!(s.block_at("a", None, at(0)), Some(STRIKE_PAUSE));
        assert_eq!((s.paused_at("a", at(1)), s.paused_at("b", at(1))), (by_host(9), None));
        assert_eq!(s.paused_at("a", at(10)), None);
        // no strike_pause: none without a duration, but a given one counts
        let mut s = Strikes::new(3, Duration::ZERO);
        assert_eq!((s.block_at("a", None, at(0)), s.paused_at("a", at(0))), (None, None));
        assert_eq!(s.block_at("a", Some(min(30)), at(0)), Some(min(30)));
        assert_eq!(s.paused_at("a", at(1)), by_host(29));
        // never shorter than what runs already
        assert_eq!(s.block_at("a", Some(min(5)), at(1)), Some(min(29)));
        assert_eq!(s.block_at("a", None, at(1)), Some(min(29)), "no strike_pause: the old one stays");
        assert_eq!(s.block_at("a", Some(min(60)), at(1)), Some(min(60)));
        // too many strikes don't shorten it either
        let mut s = Strikes::new(1, STRIKE_PAUSE);
        s.block_at("a", Some(min(60)), at(0));
        assert!(s.add_at("a", at(1)));
        assert_eq!(s.paused_at("a", at(1)), by_host(59));
    }

    #[test]
    fn wrong_passwords_lock_the_network() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut l = PasswordLock::default();
        for i in 1..=5 {
            assert!(!l.is_locked_at(ip("2001:db8:1:2::1"), at(0)));
            assert_eq!(l.failed_at(ip(&format!("2001:db8:1:2::{i}")), at(0)), i as u32, "another address of the same home");
        }
        assert!(l.is_locked_at(ip("2001:db8:1:2:ffff::9"), at(59)));
        assert!(!l.is_locked_at(ip("2001:db8:1:3::1"), at(1)), "another network");
        assert!(!l.is_locked_at(ip("2001:db8:1:2::1"), at(60)), "over");
        assert_eq!(l.failed_at(ip("203.0.113.7"), at(61)), 1);
        assert_eq!(l.failures.len(), 1, "old ones are forgotten");
        assert_eq!((l.failed_at(ip("203.0.113.8"), at(61)), l.failed_at(ip("::ffff:203.0.113.7"), at(62))), (1, 2), "IPv4: each address");
        l.logged_in(ip("203.0.113.7"));
        assert_eq!(l.failed_at(ip("203.0.113.7"), at(63)), 1, "counts from the start again");
    }

    #[test]
    fn refused_senders_do_not_fill_the_log() {
        let start = Instant::now();
        let mut r = RefusedSenders::default();
        assert_eq!(r.refuse_at(ip("203.0.113.7"), start), Some(REFUSED_LOGGED - 1));
        assert_eq!(r.refuse_at(ip("203.0.113.7"), start), None, "once each");
        let lines: Vec<usize> = (0..5000u32).filter_map(|i| r.refuse_at(IpAddr::V4((0x0b00_0000 + i).into()), start)).collect();
        assert_eq!((lines.len(), lines.last()), (REFUSED_LOGGED - 1, Some(&0)), "the last one says so");
        assert_eq!(r.logged.len(), REFUSED_LOGGED);
        assert_eq!(r.refuse_at(ip("203.0.113.8"), start + REFUSED_TIME), Some(REFUSED_LOGGED - 1), "again an hour later");
    }

    #[test]
    fn connections_per_address() {
        let c = Connections::default();
        let mut held: Vec<_> = (0..2).map(|_| c.open(ip("203.0.113.7"), 2).unwrap()).collect();
        assert!(c.open(ip("203.0.113.7"), 2).is_none());
        assert!(c.open(ip("203.0.113.8"), 2).is_some(), "another address");
        held.pop();
        assert!(c.open(ip("203.0.113.7"), 2).is_some(), "one was closed");
        let local: Vec<_> = (0..5).map(|_| c.open(ip("172.18.0.1"), 2)).collect();
        assert!(local.iter().all(Option::is_some), "a proxy");
        drop((held, local));
        assert!(c.open.lock().unwrap().is_empty());
    }
}
