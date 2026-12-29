//! Which trains' positions (TRAIN_STATES) a player gets at a tick: those near it at every one,
//! the others once a second. The game shows trains only from some hundred metres on and moves
//! the ones further away just as rarely, one of them per frame
//! (ControlCenter._updateInternal), so more would be thrown away there.

use mp_proto::Data;

/// m: the game shows trains up to 600 m away ("View Distance (AI Trains)") and keeps them until
/// 750 m; the rest is for the train's length and a player who comes towards it
pub const NEAR: f64 = 1500.0;
/// ticks between two positions of a train far away: a second. The client lets a train stand
/// after 3 s without one.
pub const FAR_TICKS: u64 = 5;
/// m/s: slower, a train stands
const STANDS: f64 = 0.05;

/// A player who gets the trains' positions.
#[derive(Debug, Clone, Copy)]
pub struct Viewer {
    pub id: u16,
    /// in the world, m; None: not known, gets every train at every tick
    pub at: Option<[f64; 2]>,
}

/// What everybody was last told of a train.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Told {
    /// the simulation's, for the acceleration
    pub speed: f64,
    stands: bool,
    rear_leads: bool,
}

impl Told {
    /// `shown`: the speed in its position, a player's train has its driver's
    pub fn new(speed: f64, shown: f64, rear_leads: bool) -> Self {
        Told { speed, stands: shown < STANDS, rear_leads }
    }

    /// Must everybody know at once? A new train, one that starts, stops or changed ends.
    pub fn is_news(&self, before: Option<&Told>) -> bool {
        before.is_none_or(|b| b.stands != self.stands || b.rear_leads != self.rear_leads)
    }
}

/// A train's entry in TRAIN_STATES.
pub(super) struct TrainState {
    pub id: u16,
    /// in the world, m; None: not known, goes to everybody
    pub at: Option<[f64; 2]>,
    pub news: bool,
    pub data: Data,
}

/// The entries `viewer` gets at tick number `tick`. `sees`: does it see this train, by what its
/// own game says (INTEREST)?
pub(super) fn for_viewer(states: &[TrainState], viewer: Viewer, tick: u64, sees: impl Fn(u16) -> bool) -> Vec<Data> {
    let is_near = |s: &TrainState| match (viewer.at, s.at) {
        (Some(a), Some(b)) => (a[0] - b[0]).hypot(a[1] - b[1]) <= NEAR,
        _ => true,
    };
    let is_turn = |s: &TrainState| u64::from(s.id) % FAR_TICKS == tick % FAR_TICKS;
    states.iter().filter(|s| s.news || is_turn(s) || is_near(s) || sees(s.id)).map(|s| s.data.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn train(id: u16, x: f64, news: bool) -> TrainState {
        TrainState { id, at: Some([x, 0.0]), news, data: Data::new().with("id", id) }
    }

    fn ids(states: &[TrainState], at: Option<[f64; 2]>, tick: u64, sees: impl Fn(u16) -> bool) -> Vec<i64> {
        for_viewer(states, Viewer { id: 1, at }, tick, sees).iter().map(|d| d.int("id")).collect()
    }

    #[test]
    fn far_trains_take_turns() {
        let near = train(10, 1400.0, false);
        let mut states = vec![near];
        states.extend((11..31).map(|id| train(id, 5000.0, false)));
        let here = Some([0.0, 0.0]);
        let mut count = std::collections::HashMap::new();
        for tick in 7..7 + FAR_TICKS {
            let got = ids(&states, here, tick, |_| false);
            assert!((4..=5).contains(&got.len()), "evenly: {got:?}");
            for id in got {
                *count.entry(id).or_insert(0) += 1;
            }
        }
        assert_eq!(count[&10], FAR_TICKS, "the near one every time");
        assert!((11..31).all(|id| count[&id] == 1), "the others once each: {count:?}");
        assert_eq!(ids(&states, None, 7, |_| false).len(), 21, "a player whose place isn't known gets all");
        assert_eq!(ids(&states, here, 7, |_| true).len(), 21, "what the player's game shows counts as near");
    }

    #[test]
    fn everybody_gets_news_at_once() {
        let states = [train(11, 5000.0, true), train(12, 5000.0, false)];
        assert_eq!(ids(&states, Some([0.0, 0.0]), 0, |_| false), vec![11]);
        let moving = Told::new(5.0, 5.0, false);
        assert!(moving.is_news(None), "a new train");
        assert!(!moving.is_news(Some(&Told::new(9.0, 9.0, false))));
        assert!(moving.is_news(Some(&Told::new(0.0, 0.0, false))), "it starts");
        assert!(Told::new(0.0, 0.0, false).is_news(Some(&moving)), "it stops");
        assert!(Told::new(5.0, 0.0, false).is_news(Some(&moving)), "its driver stopped it, the simulation follows later");
        assert!(moving.is_news(Some(&Told::new(5.0, 5.0, true))), "it changed ends");
    }
}
