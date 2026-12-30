//! Reverse proxies in front of the WebSocket port (Caddy, nginx: TLS, several servers on one
//! domain): which client a connection of theirs is for.
//!
//! A proxy adds the address it was called from to the end of `X-Forwarded-For`. Everything
//! before that came with the request, so a client can write anything there. The header only
//! counts on connections from the addresses in `trusted_proxies`, and is read from the right:
//! the first address that is no trusted proxy is the client.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

const HEADER: &str = "x-forwarded-for";

/// An address, or a network like 172.18.0.0/16.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Network {
    /// never an IPv4 address written as IPv6
    ip: IpAddr,
    prefix: u8,
}

impl Network {
    fn parse(text: &str) -> Result<Network, String> {
        let wrong = || format!("trusted_proxies: \"{text}\" is no address or network like \"127.0.0.1\" or \"172.18.0.0/16\"");
        let (address, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p.parse::<u8>().map_err(|_| wrong())?)),
            None => (text, None),
        };
        let written: IpAddr = address.parse().map_err(|_| wrong())?;
        let ip = written.to_canonical();
        let bits = if ip.is_ipv4() { 32 } else { 128 };
        // ::ffff:10.0.0.0/104 is 10.0.0.0/8
        let mapped = if written.is_ipv6() && ip.is_ipv4() { 96 } else { 0 };
        let prefix = match prefix {
            None => bits,
            Some(0) => return Err(format!("trusted_proxies: \"{text}\" is every address there is: anybody could pass for somebody else")),
            Some(p) => p.checked_sub(mapped).filter(|p| (1..=bits).contains(p)).ok_or_else(wrong)?,
        };
        Ok(Network { ip, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.ip, ip.to_canonical()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => (u32::from(a) ^ u32::from(b)) >> (32 - self.prefix) == 0,
            (IpAddr::V6(a), IpAddr::V6(b)) => (u128::from(a) ^ u128::from(b)) >> (128 - self.prefix) == 0,
            _ => false,
        }
    }
}

/// The proxies whose `X-Forwarded-For` counts (config `trusted_proxies`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies(Vec<Network>);

impl TrustedProxies {
    pub fn parse<S: AsRef<str>>(list: &[S]) -> Result<TrustedProxies, String> {
        list.iter().map(|s| s.as_ref().trim()).filter(|s| !s.is_empty()).map(Network::parse).collect::<Result<_, _>>().map(TrustedProxies)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|n| n.contains(ip))
    }

    /// Whom the proxy at `proxy` (a trusted one) passes on with this request head. Without a
    /// usable header it is the last trusted proxy known, never an address nobody vouches for.
    pub fn client(&self, proxy: IpAddr, head: &str) -> Forwarded {
        let mut last = proxy;
        let mut any = false;
        for entry in forwarded_for(head).into_iter().rev() {
            any = true;
            match address(entry) {
                Some(ip) if self.contains(ip) => last = ip,
                Some(ip) => return Forwarded::Client(ip),
                None => return Forwarded::Broken(last),
            }
        }
        // only proxies: a client in a trusted network
        if any { Forwarded::Client(last) } else { Forwarded::Missing }
    }
}

impl fmt::Display for TrustedProxies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, n) in self.0.iter().enumerate() {
            let full = if n.ip.is_ipv4() { 32 } else { 128 };
            write!(f, "{}{}", if i > 0 { ", " } else { "" }, n.ip)?;
            if n.prefix < full {
                write!(f, "/{}", n.prefix)?;
            }
        }
        Ok(())
    }
}

/// What a trusted proxy's `X-Forwarded-For` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forwarded {
    Client(IpAddr),
    /// there is none
    Missing,
    /// an entry is no address; this is the last proxy before it
    Broken(IpAddr),
}

/// Does the request say that it comes through a proxy?
pub fn is_forwarded(head: &str) -> bool {
    !forwarded_for(head).is_empty()
}

/// The entries of all `X-Forwarded-For` lines, in order.
fn forwarded_for(head: &str) -> Vec<&str> {
    head.lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        // no trimming: a proxy may let "X-Forwarded-For : ..." of a client through as a header it doesn't know
        .filter(|(name, _)| name.eq_ignore_ascii_case(HEADER))
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect()
}

/// An entry: an address, with some proxies also `1.2.3.4:5678`, `[2001:db8::1]:5678` or `[2001:db8::1]`.
fn address(entry: &str) -> Option<IpAddr> {
    let ip = entry
        .parse::<IpAddr>()
        .ok()
        .or_else(|| entry.parse::<SocketAddr>().ok().map(|a| a.ip()))
        .or_else(|| entry.strip_prefix('[')?.strip_suffix(']')?.parse::<Ipv6Addr>().ok().map(IpAddr::V6))?;
    Some(ip.to_canonical())
}

/// Where a connection comes from: its address, and the client if a proxy passed it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    peer: SocketAddr,
    client: Option<IpAddr>,
}

impl Origin {
    pub fn direct(peer: SocketAddr) -> Origin {
        Origin { peer, client: None }
    }

    pub fn through(proxy: SocketAddr, forwarded: Forwarded) -> Origin {
        let client = match forwarded {
            Forwarded::Client(ip) | Forwarded::Broken(ip) => Some(ip).filter(|&ip| ip != proxy.ip().to_canonical()),
            Forwarded::Missing => None,
        };
        Origin { peer: proxy, client }
    }

    /// Who counts for bans and limits.
    pub fn ip(&self) -> IpAddr {
        self.client.unwrap_or(self.peer.ip())
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.client {
            Some(ip) => write!(f, "{ip} via {}", self.peer),
            None => write!(f, "{}", self.peer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn proxies(list: &[&str]) -> TrustedProxies {
        TrustedProxies::parse(list).unwrap()
    }

    /// What a request with these `X-Forwarded-For` lines says, from the proxy 172.18.0.2.
    fn client(trusted: &TrustedProxies, lines: &[&str]) -> Forwarded {
        let lines: String = lines.iter().map(|l| format!("{l}\r\n")).collect();
        trusted.client(ip("172.18.0.2"), &format!("GET /x HTTP/1.1\r\nHost: a\r\n{lines}Upgrade: websocket\r\n\r\n"))
    }

    #[test]
    fn networks() {
        let p = proxies(&["127.0.0.1", " 172.18.0.9/16 ", "", "2001:db8:1::/48", "::1", "::ffff:10.0.0.0/104"]);
        for inside in ["127.0.0.1", "::ffff:127.0.0.1", "172.18.255.1", "::ffff:172.18.0.2", "2001:db8:1:ff::9", "::1", "10.200.0.1"] {
            assert!(p.contains(ip(inside)), "{inside}");
        }
        for outside in ["127.0.0.2", "172.19.0.1", "2001:db8:2::1", "::2", "11.0.0.1", "::"] {
            assert!(!p.contains(ip(outside)), "{outside}");
        }
        assert_eq!(p.to_string(), "127.0.0.1, 172.18.0.9/16, 2001:db8:1::/48, ::1, 10.0.0.0/8");
        assert!(proxies(&["128.0.0.0/1"]).contains(ip("200.1.1.1")) && proxies(&["8000::/1"]).contains(ip("fe80::1")));
        assert!(proxies(&[]).is_empty() && !proxies(&[]).contains(ip("127.0.0.1")));
        for bad in ["caddy", "172.18.0.0/33", "::/129", "0.0.0.0/0", "::/0", "::ffff:10.0.0.0/96", "::ffff:10.0.0.0/8", "10.0.0.0/", "10.0.0.0/-1", "1.2.3.4:80", "10.0.0/8"] {
            let e = TrustedProxies::parse(&["127.0.0.1", bad]).unwrap_err();
            assert!(e.contains(bad) && e.contains("trusted_proxies"), "{e}");
        }
    }

    #[test]
    fn the_client_behind_a_proxy() {
        let p = proxies(&["172.18.0.0/16"]);
        let is = |lines: &[&str], who: &str| assert_eq!(client(&p, lines), Forwarded::Client(ip(who)), "{lines:?}");
        is(&["X-Forwarded-For: 203.0.113.7"], "203.0.113.7");
        is(&["x-forwarded-for:203.0.113.7"], "203.0.113.7");
        is(&["X-Forwarded-For: 2001:db8::7"], "2001:db8::7");
        is(&["X-Forwarded-For: ::ffff:203.0.113.7"], "203.0.113.7");
        is(&["X-Forwarded-For: 203.0.113.7:51234"], "203.0.113.7");
        is(&["X-Forwarded-For: [2001:db8::7]:51234"], "2001:db8::7");
        is(&["X-Forwarded-For: [2001:db8::7]"], "2001:db8::7");
        // two proxies; a player in the proxy's own network
        is(&["X-Forwarded-For: 203.0.113.7, 172.18.0.5"], "203.0.113.7");
        is(&["X-Forwarded-For: 172.18.0.8"], "172.18.0.8");
        is(&["X-Forwarded-For: 172.18.0.8, 172.18.0.5"], "172.18.0.8");
    }

    #[test]
    fn forged_entries_do_not_count() {
        let p = proxies(&["172.18.0.0/16"]);
        let is = |lines: &[&str]| assert_eq!(client(&p, lines), Forwarded::Client(ip("203.0.113.7")), "{lines:?}");
        is(&["X-Forwarded-For: 198.51.100.1, 203.0.113.7"]);
        is(&["X-Forwarded-For: 127.0.0.1, 172.18.0.5, 203.0.113.7"]);
        is(&["X-Forwarded-For: nonsense, 203.0.113.7, 172.18.0.5"]);
        is(&["X-Forwarded-For: 198.51.100.1", "X-Forwarded-For: 203.0.113.7"]); // a proxy that adds a line
        is(&["X-Forwarded-For: 203.0.113.7", "X-Forwarded-For : 198.51.100.1"]);
        is(&["X-Forwarded-For: 203.0.113.7", " X-Forwarded-For: 198.51.100.1"]);
        is(&["X-Forwarded-For: 203.0.113.7", "X-Forwarded-For-Me: 198.51.100.1", "X-Real-IP: 198.51.100.1"]);
        // in the request line, or after the head
        assert_eq!(p.client(ip("172.18.0.2"), "GET /X-Forwarded-For:198.51.100.1 HTTP/1.1\r\nHost: a\r\n\r\n"), Forwarded::Missing);
    }

    #[test]
    fn missing_and_broken_headers() {
        let p = proxies(&["172.18.0.0/16"]);
        assert_eq!(client(&p, &[]), Forwarded::Missing);
        assert_eq!(client(&p, &["X-Forwarded-For:"]), Forwarded::Missing);
        assert_eq!(client(&p, &["X-Forwarded-For: , ,"]), Forwarded::Missing);
        for bad in ["unknown", "_hidden", "203.0.113.7.1", "203.0.113.7;", "fe80::1%eth0", "\u{fffd}", "203.0.113.7 198.51.100.1"] {
            let last = format!("X-Forwarded-For: 198.51.100.1, {bad}");
            assert_eq!(client(&p, &[&last]), Forwarded::Broken(ip("172.18.0.2")), "never what stands before it: {bad}");
            let middle = format!("X-Forwarded-For: 198.51.100.1, {bad}, 172.18.0.5");
            assert_eq!(client(&p, &[&middle]), Forwarded::Broken(ip("172.18.0.5")), "{bad}");
        }
        assert!(is_forwarded("GET / HTTP/1.1\r\nX-Forwarded-For: x\r\n\r\n") && !is_forwarded("GET / HTTP/1.1\r\nX-Forwarded-For:\r\n\r\n"));
    }

    #[test]
    fn origins() {
        let proxy: SocketAddr = "172.18.0.2:4000".parse().unwrap();
        let o = Origin::through(proxy, Forwarded::Client(ip("2001:db8::7")));
        assert_eq!((o.ip(), o.to_string().as_str()), (ip("2001:db8::7"), "2001:db8::7 via 172.18.0.2:4000"));
        for same in [Origin::direct(proxy), Origin::through(proxy, Forwarded::Missing), Origin::through(proxy, Forwarded::Broken(proxy.ip()))] {
            assert_eq!((same.ip(), same.to_string().as_str()), (proxy.ip(), "172.18.0.2:4000"));
        }
        let mapped = Origin::through("[::ffff:172.18.0.2]:4000".parse().unwrap(), Forwarded::Broken(proxy.ip()));
        assert_eq!(mapped.to_string(), "[::ffff:172.18.0.2]:4000");
    }
}
