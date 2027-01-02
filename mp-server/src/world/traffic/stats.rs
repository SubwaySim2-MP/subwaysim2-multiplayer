//! Counters of what the traffic did, for mp-sim and the status.

use std::collections::BTreeMap;

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub spawned: u64,
    pub finished: u64,
    pub removed_stuck: u64,
    pub spawn_skipped: u64,
    /// trips not run because the same trip was on the way already
    pub spawn_twins: u64,
    /// found no room in time and tried again at the next stop
    pub spawn_moved: u64,
    /// stops passed without stopping
    pub stops_passed: u64,
    /// departures at which the signal kept the doors open
    pub signal_waits: u64,
    pub unroutable: u64,
    pub platform_fallback: u64,
    /// switches to an alternative platform while waiting (updateAlternativePlatform)
    pub platform_switches: u64,
    /// detours taken because the regular route stayed blocked (updateDetour)
    pub detours: u64,
    pub trips_done: u64,
    pub routes_set: u64,
    pub routes_cancelled: u64,
    pub routes_unmatched: u64,
    pub routes_partial: u64,
    pub signals_passed: u64,
    pub passed_without_route: u64,
    pub taken_over: u64,
    pub handed_back: u64,
    /// players who stood too long although they could go
    pub player_idle: u64,
    pub player_off_route: u64,
    pub player_jumps: u64,
    pub player_spads: u64,
    /// player trains that moved back (put back before a red signal)
    pub player_back: u64,
    /// trains moved up to their stop point after a player left them past their exit signal
    pub moved_up: u64,
    pub signal_limits: u64,
    pub one_block_aspects: u64,
    /// signals that show another aspect than the one chosen when their route was set
    pub aspects_settled: u64,
    pub turnarounds: u64,
    /// trains that coupled a unit, and that left one (formation.rs)
    pub formed: [u64; 2],
    pub not_formed: u64,
    /// of them by the server, as the player took too long
    pub formed_for_players: u64,
    /// times a train had to wait for a route, by the game's reason
    pub route_waits: BTreeMap<&'static str, u64>,
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "spawned {}, finished {}, removed stuck {}, spawn skipped {}, same trip already running {}, spawn moved {}, stops passed {}, held by signal {}, unroutable {}, platform fallback {}, platform switches {}, detours {}, trips done {}, \
             routes set {} (cancelled {}, unmatched {}, partial {}), signals passed {} (without route {}), \
             taken over {}, handed back {}, idle players {}, player off route {}, jumps {}, SPADs {}, moved back {}, moved up {}, signal limits {}, one-block aspects {}, aspects changed before shown {}, turnarounds {}, coupled {}, split {} (not possible {}, for players {}), route waits {:?}",
            self.spawned,
            self.finished,
            self.removed_stuck,
            self.spawn_skipped,
            self.spawn_twins,
            self.spawn_moved,
            self.stops_passed,
            self.signal_waits,
            self.unroutable,
            self.platform_fallback,
            self.platform_switches,
            self.detours,
            self.trips_done,
            self.routes_set,
            self.routes_cancelled,
            self.routes_unmatched,
            self.routes_partial,
            self.signals_passed,
            self.passed_without_route,
            self.taken_over,
            self.handed_back,
            self.player_idle,
            self.player_off_route,
            self.player_jumps,
            self.player_spads,
            self.player_back,
            self.moved_up,
            self.signal_limits,
            self.one_block_aspects,
            self.aspects_settled,
            self.turnarounds,
            self.formed[0],
            self.formed[1],
            self.not_formed,
            self.formed_for_players,
            self.route_waits
        )
    }
}
