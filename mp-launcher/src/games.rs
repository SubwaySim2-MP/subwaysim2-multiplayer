//! The UDP sockets of the game on this PC, looked up in Windows or, with Proton, in Linux.
//!
//! The game can only search with a broadcast to 255.255.255.255. Windows sends it out
//! through one network adapter, and with a VPN or an inactive adapter in first place it
//! never reaches the relay on the same PC. The launcher therefore looks up the game's socket
//! and has its relay call it over loopback, which no adapter is involved in.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use mp_relay::RelayEvent;

pub const GAME_PROCESSES: &[&str] = &["SubwaySim2-Win64-Shipping.exe", "SubwaySim2.exe"];

/// A UDP port the game itself always has open: not the mod's.
const GAME_OWN_PORT: u16 = 11111;

/// How often the launcher looks for the game's sockets, and has the new ones called.
pub const CALL_INTERVAL: Duration = Duration::from_millis(500);
/// A new socket is called when its broadcast hasn't arrived after this time...
const CALL_AFTER: Duration = Duration::from_secs(1);
/// ...or, if it has, when the game may not get the answers (the mod ignores the call if it does).
const CALL_AFTER_HEARD: Duration = Duration::from_secs(2);
/// Calls per socket: the mod searches for 3 s after opening it.
const MAX_CALLS: u32 = 8;

struct Socket {
    seen: Instant,
    calls: u32,
}

/// Decides which sockets of the game the relay calls, and when.
#[derive(Default)]
pub struct Caller {
    sockets: HashMap<SocketAddr, Socket>,
    /// games the relay has a session for
    heard: HashSet<SocketAddr>,
}

impl Caller {
    /// The sockets to call now, of those the game has open.
    pub fn due(&mut self, open: Vec<SocketAddr>, now: Instant) -> Vec<SocketAddr> {
        self.sockets.retain(|a, _| open.contains(a));
        let mut due = Vec::new();
        for addr in open {
            let heard = self.heard.iter().any(|g| g.port() == addr.port());
            let after = if heard { CALL_AFTER_HEARD } else { CALL_AFTER };
            let s = self.sockets.entry(addr).or_insert(Socket { seen: now, calls: 0 });
            if s.calls < MAX_CALLS && now.duration_since(s.seen) >= after {
                s.calls += 1;
                due.push(addr);
            }
        }
        due
    }

    /// Follows the relay's sessions. True: this game came because it was called; its
    /// broadcast had not arrived.
    pub fn on_event(&mut self, ev: &RelayEvent) -> bool {
        match ev {
            RelayEvent::Connecting(game) => {
                let called = self.sockets.get(game).is_some_and(|s| s.calls > 0)
                    && !self.heard.iter().any(|g| g.port() == game.port());
                self.heard.insert(*game);
                called
            }
            RelayEvent::Closed(game, _) => {
                self.heard.remove(game);
                false
            }
            _ => false,
        }
    }
}

/// The names of the game's processes (MP_GAME_PROCESS overrides them, for tests).
pub fn game_processes() -> Vec<String> {
    match std::env::var("MP_GAME_PROCESS") {
        Ok(name) if !name.is_empty() => vec![name],
        _ => GAME_PROCESSES.iter().map(|p| p.to_string()).collect(),
    }
}

/// Where the UDP sockets (IPv4, as the game's) of these programs can be reached from this PC.
pub fn udp_sockets(processes: &[String]) -> Vec<SocketAddr> {
    own_sockets(processes)
        .into_iter()
        .filter(|(_, port)| *port != GAME_OWN_PORT && *port != 0)
        .map(|(ip, port)| SocketAddr::from((if ip.is_unspecified() { Ipv4Addr::LOCALHOST } else { ip }, port)))
        .collect()
}

#[cfg(windows)]
fn own_sockets(processes: &[String]) -> Vec<(Ipv4Addr, u16)> {
    let pids = windows::process_ids(processes);
    if pids.is_empty() {
        return Vec::new();
    }
    windows::udp_table().into_iter().filter(|(_, _, pid)| pids.contains(pid)).map(|(ip, port, _)| (ip, port)).collect()
}

#[cfg(target_os = "linux")]
fn own_sockets(processes: &[String]) -> Vec<(Ipv4Addr, u16)> {
    linux::udp_sockets(&linux::process_ids(processes))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn own_sockets(_processes: &[String]) -> Vec<(Ipv4Addr, u16)> {
    Vec::new()
}

/// Is one of these programs running?
#[cfg(target_os = "linux")]
pub fn running(processes: &[String]) -> bool {
    !linux::process_ids(processes).is_empty()
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashSet;
    use std::net::Ipv4Addr;

    /// Processes with one of these programs in their command line: under Proton the game is a
    /// Wine process, whose first argument is the .exe with its Windows path.
    pub fn process_ids(names: &[String]) -> HashSet<u32> {
        let Ok(proc) = std::fs::read_dir("/proc") else { return HashSet::new() };
        proc.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| runs(&c, names)))
            .collect()
    }

    /// `cmdline`: the arguments, each ended by a zero byte.
    pub fn runs(cmdline: &[u8], names: &[String]) -> bool {
        cmdline.split(|b| *b == 0).any(|arg| {
            let arg = String::from_utf8_lossy(arg);
            let program = arg.rsplit(['/', '\\']).next().unwrap_or("");
            names.iter().any(|n| n.eq_ignore_ascii_case(program))
        })
    }

    pub fn udp_sockets(pids: &HashSet<u32>) -> Vec<(Ipv4Addr, u16)> {
        let inodes: HashSet<u64> = pids.iter().flat_map(|pid| socket_inodes(*pid)).collect();
        let Ok(table) = std::fs::read_to_string("/proc/net/udp") else { return Vec::new() };
        table.lines().filter_map(udp_row).filter(|(_, _, inode)| inodes.contains(inode)).map(|(ip, port, _)| (ip, port)).collect()
    }

    fn socket_inodes(pid: u32) -> Vec<u64> {
        let Ok(open) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { return Vec::new() };
        open.filter_map(|e| std::fs::read_link(e.ok()?.path()).ok()?.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok())
            .collect()
    }

    /// A line of /proc/net/udp: address and port of a socket, and its inode. None for the head.
    pub fn udp_row(line: &str) -> Option<(Ipv4Addr, u16, u64)> {
        let mut fields = line.split_whitespace();
        let (ip, port) = fields.nth(1)?.split_once(':')?;
        // the address as the kernel holds it: in this PC's byte order
        let ip = Ipv4Addr::from(u32::from_str_radix(ip, 16).ok()?.to_ne_bytes());
        let port = u16::from_str_radix(port, 16).ok()?;
        Some((ip, port, fields.nth(7)?.parse().ok()?))
    }
}

#[cfg(windows)]
mod windows {
    use std::collections::HashSet;
    use std::net::Ipv4Addr;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, INVALID_HANDLE_VALUE, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetExtendedUdpTable, MIB_UDPROW_OWNER_PID, UDP_TABLE_OWNER_PID};
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    pub fn process_ids(names: &[String]) -> HashSet<u32> {
        let mut pids = HashSet::new();
        // SAFETY: the entry is a plain struct with its size set, as the calls ask for; the
        // snapshot is closed once.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return pids;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry);
            while more != 0 {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if names.iter().any(|n| n.eq_ignore_ascii_case(&exe)) {
                    pids.insert(entry.th32ProcessID);
                }
                more = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        pids
    }

    /// All IPv4 UDP sockets: address, port, process id.
    pub fn udp_table() -> Vec<(Ipv4Addr, u16, u32)> {
        let mut size = 16 * 1024u32;
        for _ in 0..5 {
            // u32: the alignment of the table, a count followed by its rows
            let mut buf = vec![0u32; (size as usize).div_ceil(4)];
            size = (buf.len() * 4) as u32;
            // SAFETY: the buffer has `size` bytes.
            let result = unsafe {
                GetExtendedUdpTable(buf.as_mut_ptr().cast(), &mut size, 0, AF_INET as u32, UDP_TABLE_OWNER_PID, 0)
            };
            if result == ERROR_INSUFFICIENT_BUFFER {
                size += 4 * 1024; // some room for sockets opened meanwhile
                continue;
            }
            if result != NO_ERROR {
                break;
            }
            let row_len = std::mem::size_of::<MIB_UDPROW_OWNER_PID>() / 4;
            return buf[1..]
                .chunks_exact(row_len)
                .take(buf[0] as usize)
                .map(|row| {
                    // address, port (both in network byte order), process id
                    (Ipv4Addr::from(row[0].to_ne_bytes()), u16::from_be(row[1] as u16), row[2])
                })
                .collect();
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_called_when() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let game = SocketAddr::from(([127, 0, 0, 1], 50000));
        let lan = SocketAddr::from(([192, 168, 0, 2], 50000));

        // not heard: called after a second, and reported when it answers
        let mut c = Caller::default();
        assert!(c.due(vec![game], at(0)).is_empty() && c.due(vec![game], at(500)).is_empty());
        assert_eq!(c.due(vec![game], at(1000)), [game]);
        assert!(c.on_event(&RelayEvent::Connecting(game)));

        // heard: called later, and nothing to report
        let mut c = Caller::default();
        c.due(vec![game], at(0));
        assert!(!c.on_event(&RelayEvent::Connecting(lan)));
        assert!(c.due(vec![game], at(1500)).is_empty());
        assert_eq!(c.due(vec![game], at(2000)), [game]);
        assert!(!c.on_event(&RelayEvent::Connecting(game)));

        // not forever; a socket opened again counts as new
        let calls = (0..100).filter(|i| !c.due(vec![game], at(2500 + i * 500)).is_empty()).count();
        assert_eq!(calls as u32, MAX_CALLS - 1);
        c.due(vec![], at(60000));
        assert!(c.due(vec![game], at(60500)).is_empty());
        assert_eq!(c.due(vec![game], at(62500)), [game]);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn finds_sockets_by_program() {
        let own = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let reach = SocketAddr::from(([127, 0, 0, 1], socket.local_addr().unwrap().port()));
        assert!(udp_sockets(&[own.to_uppercase()]).contains(&reach), "socket on all addresses: over loopback");
        assert!(!udp_sockets(&["no-such-game.exe".into()]).contains(&reach));
        drop(socket);
        assert!(!udp_sockets(&[own]).contains(&reach), "closed");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_proton_processes() {
        let names = game_processes();
        assert!(linux::runs(b"Z:\\games\\SubwaySim2\\Binaries\\Win64\\SubwaySim2-Win64-Shipping.exe\0-flag\0", &names));
        assert!(linux::runs(b"proton\0waitforexitandrun\0/games/SubwaySim 2/SubwaySim2.exe\0", &names));
        assert!(!linux::runs(b"/usr/bin/grep\0SubwaySim2\0", &names));
        let row = "  12: 0100007F:C350 00000000:0000 07 00000000:00000000 00:00000000 00000000  1000        0 4242 2 0000000000000000 0";
        assert_eq!(linux::udp_row(row), Some((Ipv4Addr::LOCALHOST, 50000, 4242)));
        assert_eq!(linux::udp_row("  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode"), None);
    }
}
