//! What several tests use.

use mp_server::world::traffic::{State, Traffic, SIGNAL_MARGIN};

/// Drives a train along the server's route by signals and stop points only, reporting it
/// as the game client does (PLAYER_TRAIN).
pub struct Driver {
    pub id: u16,
    pub v: f64,
    pub doors: bool,
    pub door_timer: f64,
}

impl Driver {
    pub fn step(&mut self, t: &mut Traffic, dt: f64) {
        let tr = &t.trains[&self.id];
        // where the server lets us go: end of authority (signals) and the stop point
        let mut limit = tr.eoa - tr.odo - if tr.eoa_is_signal { SIGNAL_MARGIN } else { 0.0 };
        if tr.state == State::Running {
            if let Some(target) = tr.target {
                limit = limit.min(target);
            }
        } else {
            limit = 0.0;
        }
        // doors at a stop: open on arrival, close at departure (when the route is there)
        if tr.state == State::Dwell && self.v == 0.0 && !self.doors && self.door_timer == 0.0 {
            self.doors = true;
            self.door_timer = 1.0;
        }
        if tr.state == State::Running && self.doors {
            self.doors = false;
            self.door_timer = 0.0;
            limit = 0.0; // doors closing: wait one step
        }
        let v_max = 16.0f64.min((2.0 * 0.7 * (limit - 1.0).max(0.0)).sqrt());
        self.v = if v_max > self.v { (self.v + 0.8 * dt).min(v_max) } else { v_max.max(self.v - 1.2 * dt) };
        let ds = (self.v * dt).min(limit.max(0.0));
        if ds <= 0.0 {
            self.v = 0.0;
        }
        // report the front: ds ahead of the server's front along its route
        let (mut seg, mut dist) = tr.front;
        let mut remaining = ds;
        let last = *tr.route.last().unwrap_or(&seg);
        for &s in &tr.route {
            let length = t.router.length(s);
            let start = if s == tr.front.0 { dist } else { 0.0 };
            if start + remaining <= length || s == last {
                seg = s;
                dist = length.min(start + remaining);
                break;
            }
            remaining -= length - start;
        }
        let (id, v, doors) = (self.id, self.v, self.doors);
        t.player_report(id, 7, seg, dist, v, doors);
    }
}
