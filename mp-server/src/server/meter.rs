//! What the server sends and how much work it has: the console's `net`, and tests/loadtest.py.

use std::time::{Duration, Instant};

use mp_proto::msg;

#[derive(Clone, Copy, Default)]
struct Count {
    messages: u64,
    bytes: u64,
}

impl Count {
    fn add(&mut self, bytes: usize) {
        self.messages += 1;
        self.bytes += bytes as u64;
    }
}

/// Everything since the last `net`.
pub(super) struct Meter {
    since: Instant,
    /// by message type; reliable ones under their own type, not RELIABLE
    sent: [Count; 256],
    received: [Count; 256],
    resent: u64,
    ticks: u32,
    tick_sum: Duration,
    tick_max: Duration,
    /// time the server's task worked (ticks, and what came in)
    busy: Duration,
    /// most messages that waited for one connection
    queue_max: usize,
}

/// The message type of a datagram (length prefix included).
fn type_of(datagram: &[u8]) -> u8 {
    let body = if datagram.first().is_some_and(|b| b & 0x80 != 0) { 2 } else { 1 };
    match datagram.get(body + 1) {
        Some(&msg::RELIABLE) => datagram.get(body + 4).copied().unwrap_or(msg::RELIABLE),
        Some(&t) => t,
        None => 0,
    }
}

impl Meter {
    pub(super) fn new() -> Self {
        Self {
            since: Instant::now(),
            sent: [Count::default(); 256],
            received: [Count::default(); 256],
            resent: 0,
            ticks: 0,
            tick_sum: Duration::ZERO,
            tick_max: Duration::ZERO,
            busy: Duration::ZERO,
            queue_max: 0,
        }
    }

    pub(super) fn sent(&mut self, datagram: &[u8], queued: usize) {
        self.sent[type_of(datagram) as usize].add(datagram.len());
        self.queue_max = self.queue_max.max(queued);
    }

    pub(super) fn resent(&mut self) {
        self.resent += 1;
    }

    pub(super) fn received(&mut self, datagram: &[u8]) {
        self.received[type_of(datagram) as usize].add(datagram.len());
    }

    pub(super) fn ticked(&mut self, time: Duration) {
        self.ticks += 1;
        self.tick_sum += time;
        self.tick_max = self.tick_max.max(time);
        self.busy += time;
    }

    pub(super) fn worked(&mut self, time: Duration) {
        self.busy += time;
    }

    /// The report for `players`, all rates per second and player. tests/loadtest.py reads it.
    pub(super) fn report(&self, players: usize) -> String {
        let seconds = self.since.elapsed().as_secs_f64().max(0.001);
        let per = seconds * players.max(1) as f64;
        let table = |title: &str, counts: &[Count; 256]| {
            let (messages, bytes) = counts.iter().fold((0, 0), |a, c| (a.0 + c.messages, a.1 + c.bytes));
            let mut lines = vec![format!("  {title:20} {:8.2} /s {:9.0} B/s", messages as f64 / per, bytes as f64 / per)];
            let mut types: Vec<usize> = (0..256).filter(|&t| counts[t].messages > 0).collect();
            types.sort_by_key(|&t| std::cmp::Reverse(counts[t].bytes));
            for t in types {
                let c = counts[t];
                lines.push(format!("    {:18} {:8.2} /s {:9.0} B/s", mp_proto::name(t as u8), c.messages as f64 / per, c.bytes as f64 / per));
            }
            lines
        };
        let mut lines = vec![format!(
            "Network of the last {seconds:.0} s, {players} players: tick {:.2} ms, longest {:.1} ms; busy {:.1} %; queue at most {}; {} resent",
            self.tick_sum.as_secs_f64() * 1000.0 / f64::from(self.ticks.max(1)),
            self.tick_max.as_secs_f64() * 1000.0,
            self.busy.as_secs_f64() * 100.0 / seconds,
            self.queue_max,
            self.resent
        )];
        lines.extend(table("sent to a player", &self.sent));
        lines.extend(table("received from one", &self.received));
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mp_proto::{encode, Data};

    #[test]
    fn types() {
        let long = Data::new().with("fromId", 1).with("text", "x".repeat(200));
        for data in [Data::new(), long] {
            assert_eq!(type_of(&encode(msg::CHAT, &data, None).unwrap()), msg::CHAT);
            assert_eq!(type_of(&encode(msg::CHAT, &data, Some(9)).unwrap()), msg::CHAT, "reliable: the message in it");
        }
        assert_eq!(type_of(&[]), 0);
    }
}
