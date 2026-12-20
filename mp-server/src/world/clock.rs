//! World clock: date and time of day, running at a configurable speed.

use crate::dates;

/// Simulated time as minutes since midnight of `start_day` (can exceed 1440).
#[derive(Debug, Clone)]
pub struct WorldClock {
    /// days since 1970-01-01
    pub start_day: i64,
    pub minutes: f64,
    pub timescale: f64,
    pub paused: bool,
}

impl WorldClock {
    pub fn new(start_day: i64, start_minute: f64, timescale: f64) -> Self {
        Self { start_day, minutes: start_minute, timescale, paused: false }
    }

    /// Advance by real seconds; returns the simulated seconds that passed.
    pub fn advance(&mut self, real_seconds: f64) -> f64 {
        if self.paused {
            return 0.0;
        }
        let sim = real_seconds * self.timescale;
        self.minutes += sim / 60.0;
        sim
    }

    pub fn day_index(&self) -> i64 {
        (self.minutes / 1440.0).floor() as i64
    }

    pub fn minute_of_day(&self) -> f64 {
        self.minutes - self.day_index() as f64 * 1440.0
    }

    /// Day number (days since 1970-01-01) of a day index of this clock.
    pub fn date_of_day(&self, day_index: i64) -> i64 {
        self.start_day + day_index
    }

    /// Days since 1970-01-01 of the current date (for the protocol).
    pub fn unix_day(&self) -> i64 {
        self.date_of_day(self.day_index())
    }
}

impl std::fmt::Display for WorldClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let m = self.minute_of_day();
        write!(
            f,
            "{} {:02}:{:02}:{:02}",
            dates::iso(self.unix_day()),
            (m / 60.0).floor() as i64,
            (m % 60.0).floor() as i64,
            (m * 60.0 % 60.0).floor() as i64
        )
    }
}
